//! In-memory account-chain data and builders, for tests of the account engine and anything
//! built on it. Never used with real data.
//!
//! A graph is built by listing transactions: every address's history (oldest first, with
//! the fees it paid) and activity counts are derived from them.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use async_trait::async_trait;
use ct_core::{
    AccountSummary, AccountTx, Address, Asset, BlockRef, Chain, FeePayment, HistoryPage, Transfer,
    TransferKind,
};
use ct_providers::{AccountProvider, ProviderError};

/// Deterministic Ethereum address number `n`.
pub fn eth(n: u16) -> Address {
    Address::parse(Chain::Ethereum, &format!("0x{n:040x}")).expect("valid test address")
}

/// Deterministic Ethereum transaction hash number `n`.
pub fn hash(n: u32) -> String {
    format!("0x{n:064x}")
}

/// A test token (6 decimals, like USDT) at contract address `n`.
pub fn token(n: u16) -> Asset {
    Asset::token(Chain::Ethereum, eth(n), "TOK", 6)
}

/// ETH.
pub fn ether() -> Asset {
    Asset::native(Chain::Ethereum)
}

/// One transfer for [`atx`]: (from, to, asset, amount).
pub type Move = (Address, Address, Asset, u128);

/// A successful transaction in block `block` at position `tx_index`, sent by `from` (who pays
/// `fee` wei), with `moves` in order. A native move from `from` is the transaction's own
/// value; other native moves are internal transfers.
pub fn atx(
    n: u32,
    block: u64,
    tx_index: u32,
    from: &Address,
    fee: u128,
    moves: &[Move],
) -> AccountTx {
    let time = 1_700_000_000 + block * 12;
    let transfers = moves
        .iter()
        .enumerate()
        .map(|(i, (f, t, asset, amount))| Transfer {
            tx_hash: hash(n),
            index: i as u32,
            block_height: block,
            tx_index,
            time,
            from: f.clone(),
            to: t.clone(),
            asset: asset.clone(),
            amount: ct_core::Amount::new(*amount, asset.decimals),
            kind: match (&asset.contract, f == from && i == 0) {
                (Some(_), _) => TransferKind::Token,
                (None, true) => TransferKind::Native,
                (None, false) => TransferKind::Internal,
            },
        })
        .collect();
    AccountTx {
        chain: Chain::Ethereum,
        hash: hash(n),
        block: Some(BlockRef {
            height: block,
            hash: format!("{block:064x}"),
            time,
        }),
        tx_index,
        from: from.clone(),
        to: moves.first().map(|m| m.1.clone()),
        success: true,
        fee,
        method: None,
        transfers,
    }
}

/// Serves account-chain data from memory.
#[derive(Default)]
pub struct MemoryAccount {
    txs: Vec<AccountTx>,
    contracts: HashSet<Address>,
    names: HashMap<Address, String>,
    /// Extra activity counts for addresses (busy wallets).
    activity: HashMap<Address, (u64, u64)>,
    failing: HashSet<Address>,
    /// Histories report `tx_index` 0, as token transfer lists do (transaction lookups keep it).
    pub histories_without_tx_index: bool,
    /// Histories number token transfers by their place among the address's own transfers in
    /// the transaction (as TronGrid's TRC-20 lists do); transaction lookups keep log indexes.
    pub histories_with_ordinals: bool,
    /// The chain the source says it serves (default Ethereum; addresses stay as built).
    pub chain: Option<Chain>,
    /// History page size.
    pub page: usize,
    pub calls: Mutex<HashMap<&'static str, u32>>,
}

impl MemoryAccount {
    pub fn new(txs: impl IntoIterator<Item = AccountTx>) -> Self {
        let mut txs: Vec<AccountTx> = txs.into_iter().collect();
        txs.sort_by_key(|t| (t.block.as_ref().map_or(u64::MAX, |b| b.height), t.tx_index));
        MemoryAccount {
            txs,
            page: 100,
            ..Default::default()
        }
    }

    /// Marks an address as a contract, optionally with a verified name.
    pub fn with_contract(mut self, address: &Address, name: Option<&str>) -> Self {
        self.contracts.insert(address.clone());
        if let Some(n) = name {
            self.names.insert(address.clone(), n.to_string());
        }
        self
    }

    /// Gives an address extra activity (transactions, token transfers): a busy wallet.
    pub fn with_activity(mut self, address: &Address, txs: u64, tokens: u64) -> Self {
        self.activity.insert(address.clone(), (txs, tokens));
        self
    }

    /// Lookups of this address fail (data source error).
    pub fn with_failing(mut self, address: &Address) -> Self {
        self.failing.insert(address.clone());
        self
    }

    /// Claims to serve `chain` (to test chain-specific engine rules on the same data).
    pub fn with_chain(mut self, chain: Chain) -> Self {
        self.chain = Some(chain);
        self
    }

    /// Histories leave out where each transaction sits in its block (`tx_index` 0).
    pub fn without_history_tx_index(mut self) -> Self {
        self.histories_without_tx_index = true;
        self
    }

    /// Histories number token transfers per address and transaction (0, 1, …), not by log
    /// index, like TronGrid's TRC-20 lists.
    pub fn with_history_ordinals(mut self) -> Self {
        self.histories_with_ordinals = true;
        self
    }

    pub fn with_page(mut self, page: usize) -> Self {
        self.page = page;
        self
    }

    pub fn call_count(&self, method: &str) -> u32 {
        self.calls
            .lock()
            .unwrap()
            .get(method)
            .copied()
            .unwrap_or_default()
    }

    fn count(&self, method: &'static str) {
        *self.calls.lock().unwrap().entry(method).or_default() += 1;
    }

    fn fail(&self, address: &Address) -> Result<(), ProviderError> {
        if self.failing.contains(address) {
            Err(ProviderError::BadResponse {
                source_name: "memory".into(),
                detail: format!("lookup of {address} failed"),
            })
        } else {
            Ok(())
        }
    }
}

#[async_trait]
impl AccountProvider for MemoryAccount {
    fn name(&self) -> &str {
        "memory"
    }

    fn chain(&self) -> Chain {
        self.chain.unwrap_or(Chain::Ethereum)
    }

    async fn tip_height(&self) -> Result<u64, ProviderError> {
        Ok(self
            .txs
            .iter()
            .filter_map(|t| t.block.as_ref().map(|b| b.height))
            .max()
            .unwrap_or(0)
            + 100)
    }

    async fn account(&self, address: &Address) -> Result<AccountSummary, ProviderError> {
        self.count("account");
        self.fail(address)?;
        let touching = self
            .txs
            .iter()
            .filter(|t| {
                &t.from == address
                    || t.transfers
                        .iter()
                        .any(|x| &x.from == address || &x.to == address)
            })
            .count() as u64;
        let tokens = self
            .txs
            .iter()
            .flat_map(|t| &t.transfers)
            .filter(|x| x.kind == TransferKind::Token && (&x.from == address || &x.to == address))
            .count() as u64;
        let (extra_txs, extra_tokens) = self.activity.get(address).copied().unwrap_or_default();
        Ok(AccountSummary {
            address: address.clone(),
            is_contract: self.contracts.contains(address),
            contract_name: self.names.get(address).cloned(),
            tx_count: touching + extra_txs,
            token_transfer_count: tokens + extra_tokens,
            balance: 0,
            first_seen: None,
            last_seen: None,
        })
    }

    async fn history(
        &self,
        address: &Address,
        token: Option<&Address>,
        cursor: Option<&str>,
    ) -> Result<HistoryPage, ProviderError> {
        self.count("history");
        self.fail(address)?;
        // Every movement of the asset touching the address, with fees for the native coin.
        enum Item {
            T(Transfer),
            F(FeePayment),
        }
        let mut items: Vec<Item> = Vec::new();
        for t in &self.txs {
            if token.is_none() && &t.from == address && t.fee > 0 {
                let b = t.block.as_ref().expect("confirmed");
                items.push(Item::F(FeePayment {
                    tx_hash: t.hash.clone(),
                    block_height: b.height,
                    tx_index: t.tx_index,
                    time: b.time,
                    payer: address.clone(),
                    amount: t.fee,
                }));
            }
            if !t.success {
                continue;
            }
            let mut ordinal = 0;
            for x in &t.transfers {
                if (&x.from == address || &x.to == address) && x.asset.contract.as_ref() == token {
                    let mut x = x.clone();
                    if self.histories_with_ordinals && x.kind == TransferKind::Token {
                        x.index = ordinal;
                        ordinal += 1;
                    }
                    items.push(Item::T(x));
                }
            }
        }
        let start: usize = cursor.map(|c| c.parse().expect("cursor")).unwrap_or(0);
        let end = (start + self.page).min(items.len());
        let mut page = HistoryPage {
            next: (end < items.len()).then(|| end.to_string()),
            ..Default::default()
        };
        for item in items.drain(start..end) {
            match item {
                Item::T(mut t) => {
                    if self.histories_without_tx_index {
                        t.tx_index = 0;
                    }
                    page.transfers.push(t)
                }
                Item::F(mut f) => {
                    if self.histories_without_tx_index {
                        f.tx_index = 0;
                    }
                    page.fees.push(f)
                }
            }
        }
        Ok(page)
    }

    async fn tx(&self, hash: &str) -> Result<AccountTx, ProviderError> {
        self.count("tx");
        self.txs
            .iter()
            .find(|t| t.hash == hash)
            .cloned()
            .ok_or_else(|| ProviderError::NotFound(hash.to_string()))
    }

    async fn recent(
        &self,
        address: &Address,
        cursor: Option<&str>,
    ) -> Result<HistoryPage, ProviderError> {
        self.count("recent");
        self.fail(address)?;
        let mut items: Vec<Transfer> = self
            .txs
            .iter()
            .filter(|t| t.success)
            .flat_map(|t| &t.transfers)
            .filter(|x| &x.from == address || &x.to == address)
            .cloned()
            .collect();
        items.sort_by_key(|t| std::cmp::Reverse(t.position()));
        let start: usize = cursor.map(|c| c.parse().expect("cursor")).unwrap_or(0);
        let end = (start + self.page).min(items.len());
        Ok(HistoryPage {
            next: (end < items.len()).then(|| end.to_string()),
            transfers: items.drain(start.min(end)..end).collect(),
            fees: Vec::new(),
        })
    }
}

/// Everything an account trace fetched, so it can be replayed offline (golden tests, bug
/// reports).
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct AccountRecording {
    pub chain: Option<Chain>,
    pub txs: std::collections::BTreeMap<String, AccountTx>,
    /// Keyed by address string.
    pub accounts: std::collections::BTreeMap<String, AccountSummary>,
    /// Keyed by `address|token|cursor` (empty token: native; empty cursor: first page).
    pub history: std::collections::BTreeMap<String, HistoryPage>,
}

fn history_key(address: &Address, token: Option<&Address>, cursor: Option<&str>) -> String {
    format!(
        "{}|{}|{}",
        address,
        token.map(ToString::to_string).unwrap_or_default(),
        cursor.unwrap_or_default()
    )
}

/// Wraps an account source and records every successful answer.
pub struct AccountRecorder<'a> {
    inner: &'a dyn AccountProvider,
    recording: Mutex<AccountRecording>,
}

impl<'a> AccountRecorder<'a> {
    pub fn new(inner: &'a dyn AccountProvider) -> Self {
        AccountRecorder {
            inner,
            recording: Mutex::new(AccountRecording {
                chain: Some(inner.chain()),
                ..Default::default()
            }),
        }
    }

    pub fn into_recording(self) -> AccountRecording {
        self.recording.into_inner().unwrap()
    }
}

#[async_trait]
impl AccountProvider for AccountRecorder<'_> {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn chain(&self) -> Chain {
        self.inner.chain()
    }

    async fn tip_height(&self) -> Result<u64, ProviderError> {
        self.inner.tip_height().await
    }

    async fn account(&self, address: &Address) -> Result<AccountSummary, ProviderError> {
        let s = self.inner.account(address).await?;
        self.recording
            .lock()
            .unwrap()
            .accounts
            .insert(address.to_string(), s.clone());
        Ok(s)
    }

    async fn history(
        &self,
        address: &Address,
        token: Option<&Address>,
        cursor: Option<&str>,
    ) -> Result<HistoryPage, ProviderError> {
        let page = self.inner.history(address, token, cursor).await?;
        self.recording
            .lock()
            .unwrap()
            .history
            .insert(history_key(address, token, cursor), page.clone());
        Ok(page)
    }

    async fn tx(&self, hash: &str) -> Result<AccountTx, ProviderError> {
        let t = self.inner.tx(hash).await?;
        self.recording
            .lock()
            .unwrap()
            .txs
            .insert(hash.to_string(), t.clone());
        Ok(t)
    }

    async fn recent(
        &self,
        address: &Address,
        cursor: Option<&str>,
    ) -> Result<HistoryPage, ProviderError> {
        // Traces never ask for an address's activity; nothing to record.
        self.inner.recent(address, cursor).await
    }
}

/// Serves exactly what an [`AccountRecording`] holds; anything else is "not found".
pub struct AccountReplay {
    recording: AccountRecording,
}

impl AccountReplay {
    pub fn new(recording: AccountRecording) -> Self {
        AccountReplay { recording }
    }
}

#[async_trait]
impl AccountProvider for AccountReplay {
    fn name(&self) -> &str {
        "replay"
    }

    fn chain(&self) -> Chain {
        self.recording.chain.unwrap_or(Chain::Ethereum)
    }

    async fn tip_height(&self) -> Result<u64, ProviderError> {
        Ok(self
            .recording
            .txs
            .values()
            .filter_map(|t| t.block.as_ref().map(|b| b.height))
            .max()
            .unwrap_or(0))
    }

    async fn account(&self, address: &Address) -> Result<AccountSummary, ProviderError> {
        self.recording
            .accounts
            .get(address.as_str())
            .cloned()
            .ok_or_else(|| ProviderError::NotFound(address.to_string()))
    }

    async fn history(
        &self,
        address: &Address,
        token: Option<&Address>,
        cursor: Option<&str>,
    ) -> Result<HistoryPage, ProviderError> {
        self.recording
            .history
            .get(&history_key(address, token, cursor))
            .cloned()
            .ok_or_else(|| ProviderError::NotFound(format!("history of {address}")))
    }

    async fn tx(&self, hash: &str) -> Result<AccountTx, ProviderError> {
        self.recording
            .txs
            .get(hash)
            .cloned()
            .ok_or_else(|| ProviderError::NotFound(hash.to_string()))
    }

    async fn recent(
        &self,
        _address: &Address,
        _cursor: Option<&str>,
    ) -> Result<HistoryPage, ProviderError> {
        Err(ProviderError::Unsupported(
            "a recording holds no address activity".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::{AccountSeed, AccountTraceConfig, trace_account};
    use crate::labels::NoLabels;

    #[tokio::test]
    async fn a_recorded_trace_replays_the_same() {
        let tok = token(500);
        let p = MemoryAccount::new([
            atx(1, 100, 0, &eth(1), 0, &[(eth(1), eth(2), tok.clone(), 100)]),
            atx(2, 101, 0, &eth(2), 0, &[(eth(2), eth(3), tok.clone(), 70)]),
        ]);
        let seed = AccountSeed {
            tx_hash: hash(1),
            to: eth(2),
            token: Some(eth(500)),
        };
        let config = AccountTraceConfig {
            min_amount: Some(1),
            ..Default::default()
        };
        let rec = AccountRecorder::new(&p);
        let a = trace_account(&rec, &NoLabels, seed.clone(), config.clone(), &mut |_| {})
            .await
            .unwrap();
        let json = serde_json::to_string(&rec.into_recording()).unwrap();
        let replay = AccountReplay::new(serde_json::from_str(&json).unwrap());
        let b = trace_account(&replay, &NoLabels, seed, config, &mut |_| {})
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_string(&a.leads).unwrap(),
            serde_json::to_string(&b.leads).unwrap()
        );
    }
}
