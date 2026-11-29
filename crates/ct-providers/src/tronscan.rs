//! Tron from Tronscan's public API (apilist.tronscanapi.com), the fallback for TronGrid.
//!
//! Answers `account` (with exact activity counts, which TronGrid lacks), `tx` and
//! `tip_height`. It cannot page an address's history in chain order (its transfer lists are
//! capped at 10,000 rows and do not sort reliably oldest first), so `history` and `recent`
//! are unsupported (the fallback wrapper then uses TronGrid). Endpoints that need a key
//! (`/api/accountv2`) are not used.
//!
//! In `tx()`, internal transactions come grouped by call depth and TRC-20 transfers without
//! their event index, so their `index` is their position in Tronscan's listing (TronGrid
//! reports execution order and event indexes).

use std::sync::Arc;

use async_trait::async_trait;
use ct_core::{
    AccountSummary, AccountTx, Address, Amount, Asset, BlockRef, Chain, HistoryPage, Transfer,
    TransferKind,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::account::{AccountProvider, normalize_tx_hash, require_chain};
use crate::error::{ProviderError, Result};
use crate::http::{HttpClient, Transport, get_json};

pub struct Tronscan {
    name: String,
    base: String,
    http: Arc<dyn Transport>,
}

impl Tronscan {
    pub fn new(name: impl Into<String>, base: impl Into<String>, http: HttpClient) -> Self {
        Self::with_transport(name, base, Arc::new(http))
    }

    /// The public API, apilist.tronscanapi.com (no key).
    pub fn mainnet(http: HttpClient) -> Self {
        Self::new(
            "apilist.tronscanapi.com",
            "https://apilist.tronscanapi.com",
            http,
        )
    }

    pub fn with_transport(
        name: impl Into<String>,
        base: impl Into<String>,
        http: Arc<dyn Transport>,
    ) -> Self {
        Tronscan {
            name: name.into(),
            base: base.into().trim_end_matches('/').to_string(),
            http,
        }
    }

    fn bad(&self, detail: impl Into<String>) -> ProviderError {
        ProviderError::BadResponse {
            source_name: self.name.clone(),
            detail: detail.into(),
        }
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        get_json(
            self.http.as_ref(),
            &self.name,
            &format!("{}{}", self.base, path),
        )
        .await
    }

    fn tron(&self, s: &str) -> Result<Address> {
        let s = s.trim();
        let parsed = if s.starts_with('T') {
            Address::parse(Chain::Tron, s)
        } else {
            Address::tron_from_hex(s)
        };
        parsed.map_err(|e| self.bad(format!("address {s:?}: {e}")))
    }

    fn build_tx(&self, t: TsTx, block_hash: Option<String>) -> Result<AccountTx> {
        let hash = normalize_tx_hash(Chain::Tron, t.hash.as_deref().unwrap_or(""))?;
        let data = t.contract_data.unwrap_or_default();
        let from = self.tron(data.owner_address.as_deref().unwrap_or(""))?;
        let to = match t.contract_type {
            Some(1) => data
                .to_address
                .as_deref()
                .map(|a| self.tron(a))
                .transpose()?,
            Some(31) => data
                .contract_address
                .as_deref()
                .map(|a| self.tron(a))
                .transpose()?,
            _ => None,
        };
        let block = match (t.block, block_hash) {
            (Some(height), Some(h)) if height > 0 => Some(BlockRef {
                height,
                hash: h.to_ascii_lowercase(),
                time: t.timestamp.unwrap_or(0) / 1000,
            }),
            _ => None,
        };
        let success = block.is_some() && t.contract_ret.as_deref() == Some("SUCCESS");
        let (height, time) = block.as_ref().map_or((0, 0), |b| (b.height, b.time));
        let c = t.cost.unwrap_or_default();
        let fee = u128::from(c.net_fee)
            + u128::from(c.energy_fee)
            + u128::from(c.multi_sign_fee)
            + u128::from(c.memo_fee)
            + u128::from(c.fee);
        let method = match (t.contract_type, data.data.as_deref()) {
            (Some(31), Some(d)) if d.len() >= 8 => Some(format!("0x{}", &d[..8])),
            _ => None,
        };
        let trx = Asset::native(Chain::Tron);
        let mut transfers = Vec::new();
        if success {
            let top = match t.contract_type {
                Some(1) => data.amount,
                Some(31) => data.call_value,
                _ => None,
            };
            if let (Some(a), Some(r)) = (top.filter(|a| *a > 0), &to) {
                transfers.push(Transfer {
                    tx_hash: hash.clone(),
                    index: 0,
                    block_height: height,
                    tx_index: 0,
                    time,
                    from: from.clone(),
                    to: r.clone(),
                    asset: trx.clone(),
                    amount: Amount::new(u128::from(a), trx.decimals),
                    kind: TransferKind::Native,
                });
            }
            // Grouped by call depth ("1", "2", ...): listed depth by depth.
            let mut depths: Vec<(u32, Vec<TsInternal>)> = t
                .internal_transactions
                .into_iter()
                .filter_map(|(k, v)| k.parse().ok().map(|d| (d, v)))
                .collect();
            depths.sort_by_key(|(d, _)| *d);
            for (k, it) in depths.into_iter().flat_map(|(_, v)| v).enumerate() {
                if it.rejected {
                    continue;
                }
                let amount: u64 = it
                    .token_list
                    .iter()
                    .filter(|t| t.token_id.as_deref() == Some("_"))
                    .filter_map(|t| t.call_value)
                    .sum();
                if amount == 0 {
                    continue;
                }
                transfers.push(Transfer {
                    tx_hash: hash.clone(),
                    index: k as u32 + 1,
                    block_height: height,
                    tx_index: 0,
                    time,
                    from: self.tron(&it.caller_address)?,
                    to: self.tron(&it.transfer_to_address)?,
                    asset: trx.clone(),
                    amount: Amount::new(u128::from(amount), trx.decimals),
                    kind: TransferKind::Internal,
                });
            }
            let mut skipped = 0usize;
            for (i, tt) in t.trc20_transfer_info.iter().enumerate() {
                if tt.kind.as_deref().is_some_and(|k| k != "Transfer") {
                    continue;
                }
                let (Some(decimals), Some(contract)) =
                    (tt.decimals, tt.contract_address.as_deref())
                else {
                    skipped += 1;
                    continue;
                };
                let amount =
                    match Amount::from_raw_str(tt.amount_str.as_deref().unwrap_or(""), decimals) {
                        Ok(a) if a.raw > 0 => a,
                        Ok(_) => continue,
                        Err(_) => {
                            skipped += 1;
                            continue;
                        }
                    };
                let symbol = tt.symbol.as_deref().unwrap_or("").trim();
                transfers.push(Transfer {
                    tx_hash: hash.clone(),
                    index: i as u32,
                    block_height: height,
                    tx_index: 0,
                    time,
                    from: self.tron(tt.from_address.as_deref().unwrap_or(""))?,
                    to: self.tron(tt.to_address.as_deref().unwrap_or(""))?,
                    asset: Asset::token(
                        Chain::Tron,
                        self.tron(contract)?,
                        if symbol.is_empty() { "?" } else { symbol },
                        decimals,
                    ),
                    amount,
                    kind: TransferKind::Token,
                });
            }
            if skipped > 0 {
                tracing::warn!(tx = %hash, skipped, "TRC-20 transfers without decimals or beyond 128 bits skipped");
            }
        }
        Ok(AccountTx {
            chain: Chain::Tron,
            hash,
            block,
            tx_index: 0,
            from,
            to,
            success,
            fee,
            method,
            transfers,
        })
    }
}

// ---- JSON shapes --------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct TsCost {
    #[serde(default)]
    net_fee: u64,
    #[serde(default)]
    energy_fee: u64,
    #[serde(default)]
    multi_sign_fee: u64,
    #[serde(rename = "memoFee", default)]
    memo_fee: u64,
    /// Other fees (account creation).
    #[serde(default)]
    fee: u64,
}

#[derive(Debug, Default, Deserialize)]
struct TsContractData {
    #[serde(default)]
    owner_address: Option<String>,
    #[serde(default)]
    to_address: Option<String>,
    #[serde(default)]
    amount: Option<u64>,
    #[serde(default)]
    contract_address: Option<String>,
    #[serde(default)]
    call_value: Option<u64>,
    #[serde(default)]
    data: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TsTokenValue {
    #[serde(default)]
    token_id: Option<String>,
    #[serde(default)]
    call_value: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct TsInternal {
    #[serde(default)]
    rejected: bool,
    caller_address: String,
    transfer_to_address: String,
    #[serde(default)]
    token_list: Vec<TsTokenValue>,
}

#[derive(Debug, Deserialize)]
struct TsTrc20 {
    #[serde(default)]
    from_address: Option<String>,
    #[serde(default)]
    to_address: Option<String>,
    #[serde(default)]
    contract_address: Option<String>,
    #[serde(default)]
    amount_str: Option<String>,
    #[serde(default)]
    decimals: Option<u8>,
    #[serde(default)]
    symbol: Option<String>,
    #[serde(rename = "type", default)]
    kind: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TsTx {
    #[serde(default)]
    hash: Option<String>,
    #[serde(default)]
    block: Option<u64>,
    #[serde(default)]
    timestamp: Option<u64>,
    #[serde(rename = "contractRet", default)]
    contract_ret: Option<String>,
    #[serde(rename = "contractType", default)]
    contract_type: Option<u32>,
    #[serde(rename = "contractData", default)]
    contract_data: Option<TsContractData>,
    #[serde(default)]
    cost: Option<TsCost>,
    #[serde(default, deserialize_with = "internal_map")]
    internal_transactions: std::collections::BTreeMap<String, Vec<TsInternal>>,
    #[serde(rename = "trc20TransferInfo", default)]
    trc20_transfer_info: Vec<TsTrc20>,
}

/// `internal_transactions` is a map by call depth, or `{}`/`[]` when there are none.
fn internal_map<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<std::collections::BTreeMap<String, Vec<TsInternal>>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    match v {
        serde_json::Value::Object(_) => serde_json::from_value(v).map_err(serde::de::Error::custom),
        _ => Ok(Default::default()),
    }
}

#[derive(Debug, Deserialize)]
struct TsAccount {
    #[serde(default)]
    address: Option<String>,
    #[serde(default)]
    balance: Option<u64>,
    #[serde(rename = "accountType", default)]
    account_type: Option<u32>,
    #[serde(default)]
    transactions: Option<u64>,
    #[serde(default)]
    date_created: Option<u64>,
    #[serde(default)]
    latest_operation_time: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct TsContracts {
    #[serde(default)]
    data: Vec<TsContract>,
}

#[derive(Debug, Deserialize)]
struct TsContract {
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TsTotal {
    #[serde(default)]
    total: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct TsBlocks {
    #[serde(default)]
    data: Vec<TsBlock>,
}

#[derive(Debug, Deserialize)]
struct TsBlock {
    hash: String,
}

#[async_trait]
impl AccountProvider for Tronscan {
    fn name(&self) -> &str {
        &self.name
    }

    fn chain(&self) -> Chain {
        Chain::Tron
    }

    async fn tip_height(&self) -> Result<u64> {
        #[derive(Deserialize)]
        struct Db {
            block: u64,
        }
        #[derive(Deserialize)]
        struct Status {
            database: Db,
        }
        let s: Status = self.get("/api/system/status").await?;
        Ok(s.database.block)
    }

    /// `tx_count` is Tronscan's count of transactions in and out; `token_transfer_count` its
    /// count of TRC-20 transfers (both exact as far as Tronscan counts).
    async fn account(&self, address: &Address) -> Result<AccountSummary> {
        require_chain(Chain::Tron, address)?;
        let a: TsAccount = self.get(&format!("/api/account?address={address}")).await?;
        let mut summary = AccountSummary {
            address: address.clone(),
            is_contract: false,
            contract_name: None,
            tx_count: 0,
            token_transfer_count: 0,
            balance: 0,
            first_seen: None,
            last_seen: None,
        };
        if a.address.as_deref() != Some(address.as_str()) {
            // Not activated: no activity at all.
            return Ok(summary);
        }
        summary.balance = u128::from(a.balance.unwrap_or(0));
        summary.tx_count = a.transactions.unwrap_or(0);
        summary.first_seen = a.date_created.filter(|t| *t > 0).map(|t| t / 1000);
        summary.last_seen = a.latest_operation_time.filter(|t| *t > 0).map(|t| t / 1000);
        summary.is_contract = a.account_type == Some(2);
        if summary.is_contract {
            let c: TsContracts = self
                .get(&format!("/api/contract?contract={address}"))
                .await?;
            summary.contract_name = c
                .data
                .into_iter()
                .next()
                .and_then(|c| c.name)
                .filter(|n| !n.trim().is_empty());
        }
        let t: TsTotal = self
            .get(&format!(
                "/api/token_trc20/transfers?relatedAddress={address}&limit=1&start=0"
            ))
            .await?;
        summary.token_transfer_count = t.total.unwrap_or(0);
        Ok(summary)
    }

    async fn history(
        &self,
        _: &Address,
        _: Option<&Address>,
        _: Option<&str>,
    ) -> Result<HistoryPage> {
        Err(ProviderError::Unsupported(format!(
            "{}: address history in chain order",
            self.name
        )))
    }

    async fn tx(&self, hash: &str) -> Result<AccountTx> {
        let hash = normalize_tx_hash(Chain::Tron, hash)?;
        let t: TsTx = self
            .get(&format!("/api/transaction-info?hash={hash}"))
            .await?;
        if t.hash.is_none() {
            return Err(ProviderError::NotFound(format!("Tron transaction {hash}")));
        }
        let block_hash = match t.block {
            Some(n) if n > 0 => {
                let b: TsBlocks = self.get(&format!("/api/block?number={n}")).await?;
                Some(
                    b.data
                        .into_iter()
                        .next()
                        .ok_or_else(|| self.bad(format!("block {n} not listed")))?
                        .hash,
                )
            }
            _ => None,
        };
        self.build_tx(t, block_hash)
    }

    async fn recent(&self, _: &Address, _: Option<&str>) -> Result<HistoryPage> {
        Err(ProviderError::Unsupported(format!(
            "{}: recent activity",
            self.name
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::Fixtures;

    const ACCOUNT: &str = "TWhM1wFtEbqMNXiffbhDFEmzuS7r4tGj2h";
    const USDT: &str = "TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t";

    fn api(set: &str) -> Tronscan {
        Tronscan::with_transport(
            "apilist.tronscanapi.com",
            "https://apilist.tronscanapi.com",
            Arc::new(Fixtures::new("tronscan", set)),
        )
    }

    fn tron(a: &str) -> Address {
        Address::parse(Chain::Tron, a).unwrap()
    }

    /// The same four transactions as the TronGrid tests: Tronscan's fee parts add up to the
    /// fee java-tron reports, and the movements match.
    #[tokio::test]
    async fn transactions_match_trongrid() {
        let t = api("txs");
        let trx = t
            .tx("78b5e1044c72e378d248dcadffa42556543ed03f18b1c38cbd1f1afddbfc9a3c")
            .await
            .unwrap();
        assert!(trx.success);
        assert_eq!(trx.fee, 100_000);
        assert_eq!(trx.to, Some(tron(ACCOUNT)));
        assert_eq!(trx.transfers.len(), 1);
        assert_eq!(trx.transfers[0].amount.raw, 1_898_301_000);
        assert_eq!(trx.block.as_ref().unwrap().height, 5_251_381);

        let usdt = t
            .tx("1c0004bccd78c4be3b304ef5fd7824f9dea3a6a1340968f2fdbead864fa8e759")
            .await
            .unwrap();
        assert_eq!(usdt.fee, 296_310);
        assert_eq!(usdt.method.as_deref(), Some("0xa9059cbb"));
        assert_eq!(usdt.transfers.len(), 1);
        assert_eq!(usdt.transfers[0].amount, Amount::new(10, 6));
        assert_eq!(usdt.transfers[0].asset.contract, Some(tron(USDT)));
        assert_eq!(usdt.transfers[0].to, tron(ACCOUNT));

        let failed = t
            .tx("fb01a0f0eee8352a12723a80a379b1a3a452ff000768b71d59f96704791b615f")
            .await
            .unwrap();
        assert!(!failed.success);
        assert_eq!(failed.fee, 4_440 + 109_660);
        assert!(failed.transfers.is_empty());

        let swap = t
            .tx("1d7e3bf1c6c2d7a3dd28f53bff1eed2d622e69b012942dc28c32ac439dd88757")
            .await
            .unwrap();
        assert_eq!(swap.fee, 884_990);
        let internal: Vec<_> = swap
            .transfers
            .iter()
            .filter(|t| t.kind == TransferKind::Internal)
            .collect();
        assert_eq!(internal.len(), 1);
        assert_eq!(internal[0].amount.raw, 62_460_416_712);
        assert_eq!(internal[0].to, tron("TAAMpPWJvMRnbkNuDNPTFyWcDUrvorqaaZ"));
        assert_eq!(
            swap.block.unwrap().hash,
            "000000000162a3283854264cbdde633a16b386ed1e58ebdcd06acb4d5d61ce17"
        );
    }

    /// Live check against apilist.tronscanapi.com. Run with `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore = "network"]
    async fn live_tronscan() {
        let t = Tronscan::mainnet(HttpClient::new(crate::public_http_config()).unwrap());
        assert!(t.tip_height().await.unwrap() > 80_000_000);
        let tx = t
            .tx("1c0004bccd78c4be3b304ef5fd7824f9dea3a6a1340968f2fdbead864fa8e759")
            .await
            .unwrap();
        assert_eq!(tx.fee, 296_310);
        let a = t.account(&tron(ACCOUNT)).await.unwrap();
        assert!(a.tx_count > 800);
    }

    #[tokio::test]
    async fn accounts_with_exact_counts() {
        let t = api("accounts");
        let usdt = t.account(&tron(USDT)).await.unwrap();
        assert!(usdt.is_contract);
        assert_eq!(usdt.contract_name.as_deref(), Some("TetherToken"));
        let acc = t.account(&tron(ACCOUNT)).await.unwrap();
        assert!(!acc.is_contract);
        assert_eq!(acc.first_seen, Some(1_545_806_355));
        assert!(acc.tx_count > 800, "{}", acc.tx_count);
        assert!(
            acc.token_transfer_count > 500,
            "{}",
            acc.token_transfer_count
        );
        assert!(matches!(
            t.history(&acc.address, None, None).await,
            Err(ProviderError::Unsupported(_))
        ));
    }
}
