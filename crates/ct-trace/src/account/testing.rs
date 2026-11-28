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
        Chain::Ethereum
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
            for x in &t.transfers {
                if (&x.from == address || &x.to == address) && x.asset.contract.as_ref() == token {
                    items.push(Item::T(x.clone()));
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
                Item::T(t) => page.transfers.push(t),
                Item::F(f) => page.fees.push(f),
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
}
