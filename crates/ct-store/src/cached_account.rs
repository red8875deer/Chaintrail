//! [`CachedAccount`]: a caching wrapper around any [`AccountProvider`] (Ethereum, Tron).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ct_core::{AccountSummary, AccountTx, Address, Chain, HistoryPage, TokenBalance};
use ct_providers::account::normalize_tx_hash;
use ct_providers::{AccountProvider, Result};

use crate::cached::{CachePolicy, CacheStats};
use crate::error::StoreError;
use crate::store::Store;

/// Blocks behind the tip after which Ethereum data is treated as final (two epochs: blocks
/// are finalised by then).
pub const ETHEREUM_SAFE_DEPTH: u64 = 64;
/// Blocks behind the tip after which Tron data is treated as final (solidified after about
/// 19 blocks).
pub const TRON_SAFE_DEPTH: u64 = 20;
/// How long a fetched tip height is reused for finality decisions.
const TIP_REUSE: Duration = Duration::from_secs(30);

/// The safe confirmation depth of a chain.
pub fn safe_depth(chain: Chain) -> u64 {
    match chain {
        Chain::Tron => TRON_SAFE_DEPTH,
        Chain::Ethereum => ETHEREUM_SAFE_DEPTH,
        Chain::Bitcoin => crate::cached::BITCOIN_SAFE_DEPTH,
    }
}

/// An [`AccountProvider`] that answers from the local [`Store`] when it can and otherwise
/// asks `inner`, saving what it fetched.
///
/// Data deeper than the chain's safe confirmation depth ([`safe_depth`]) below the tip is
/// final and kept forever; everything else expires after [`CachePolicy::volatile_ttl`]:
///
/// - **`tx`**: cached (forever) only once its block is at least the safe depth deep;
///   unconfirmed and recent transactions are fetched again each time.
/// - **`history`**: a page is final (served forever) when another page follows it and its
///   newest movement is at least the safe depth deep (a page ends at its newest movement, so
///   no later block can add to it). The last page and pages near the tip are cached for
///   `volatile_ttl`. A page with no movement is never final.
/// - **`recent`** and **`account`**: cached for `volatile_ttl` (recent activity and balances
///   change).
/// - **`tip_height`**: never cached; the latest answer is reused for 30 s to decide
///   finality. When the tip cannot be fetched nothing is cached as final.
///
/// Keys: the chain, normalised hashes ([`normalize_tx_hash`]) and addresses
/// ([`Address::as_str`]); cursors as given (they carry their source). The cache never makes
/// a request fail: database errors are logged and treated as misses, and errors from
/// `inner` are returned unchanged and never cached.
pub struct CachedAccount<P> {
    inner: P,
    store: Store,
    policy: CachePolicy,
    hits: AtomicU64,
    misses: AtomicU64,
    tip: Mutex<Option<(Instant, u64)>>,
}

impl<P: AccountProvider> CachedAccount<P> {
    pub fn new(inner: P, store: Store, policy: CachePolicy) -> Self {
        CachedAccount {
            inner,
            store,
            policy,
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            tip: Mutex::new(None),
        }
    }

    pub fn stats(&self) -> CacheStats {
        CacheStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
        }
    }

    /// The wrapped provider.
    pub fn inner(&self) -> &P {
        &self.inner
    }

    fn chain_key(&self) -> &'static str {
        self.inner.chain().as_str()
    }

    async fn lookup<T, F>(&self, what: &'static str, read: F) -> Option<T>
    where
        F: FnOnce(&Store) -> std::result::Result<Option<T>, StoreError> + Send + 'static,
        T: Send + 'static,
    {
        let found = self.store.run(read).await.unwrap_or_else(|e| {
            tracing::warn!(what, error = %e, "cache read failed; fetching instead");
            None
        });
        let counter = if found.is_some() {
            &self.hits
        } else {
            &self.misses
        };
        counter.fetch_add(1, Ordering::Relaxed);
        found
    }

    async fn save<F>(&self, what: &'static str, write: F)
    where
        F: FnOnce(&Store) -> std::result::Result<(), StoreError> + Send + 'static,
    {
        if let Err(e) = self.store.run(write).await {
            tracing::warn!(what, error = %e, "cache write failed; result not cached");
        }
    }

    /// The tip height for finality decisions (`None` when it cannot be fetched).
    async fn known_tip(&self) -> Option<u64> {
        let remembered = self.tip.lock().ok().and_then(|g| *g);
        if let Some((_, tip)) = remembered.filter(|(at, _)| at.elapsed() < TIP_REUSE) {
            return Some(tip);
        }
        match self.inner.tip_height().await {
            Ok(tip) => {
                self.remember_tip(tip);
                Some(tip)
            }
            Err(e) => {
                tracing::debug!(error = %e, "tip height unavailable; nothing cached as final");
                None
            }
        }
    }

    fn remember_tip(&self, tip: u64) {
        if let Ok(mut guard) = self.tip.lock() {
            *guard = Some((Instant::now(), tip));
        }
    }

    /// Whether data of `height` is deep enough to be final.
    async fn is_deep(&self, height: u64) -> bool {
        let depth = safe_depth(self.inner.chain());
        self.known_tip()
            .await
            .is_some_and(|tip| height.saturating_add(depth) <= tip)
    }

    /// Whether a history page can never change (see [`CachedAccount`]).
    async fn page_final(&self, page: &HistoryPage) -> bool {
        if page.next.is_none() {
            return false;
        }
        let newest = page
            .transfers
            .iter()
            .map(|t| t.block_height)
            .chain(page.fees.iter().map(|f| f.block_height))
            .max();
        match newest {
            Some(h) => self.is_deep(h).await,
            None => false,
        }
    }
}

#[async_trait]
impl<P: AccountProvider> AccountProvider for CachedAccount<P> {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn chain(&self) -> Chain {
        self.inner.chain()
    }

    async fn tip_height(&self) -> Result<u64> {
        let tip = self.inner.tip_height().await?;
        self.remember_tip(tip);
        Ok(tip)
    }

    async fn account(&self, address: &Address) -> Result<AccountSummary> {
        let (chain, key) = (self.chain_key(), address.as_str().to_owned());
        let ttl = self.policy.volatile_ttl;
        let k = key.clone();
        if let Some(s) = self
            .lookup("account", move |store| {
                let row = store.get_acct_summary(chain, &k)?;
                Ok(row.filter(|r| r.is_fresh(ttl)).map(|r| r.value))
            })
            .await
        {
            return Ok(s);
        }
        let summary = self.inner.account(address).await?;
        let s = summary.clone();
        self.save("account", move |store| {
            store.put_acct_summary(chain, &key, &s)
        })
        .await;
        Ok(summary)
    }

    async fn history(
        &self,
        address: &Address,
        token: Option<&Address>,
        cursor: Option<&str>,
    ) -> Result<HistoryPage> {
        let chain = self.chain_key();
        let key = (
            address.as_str().to_owned(),
            token.map(|t| t.as_str().to_owned()).unwrap_or_default(),
            cursor.unwrap_or("").trim().to_owned(),
        );
        let ttl = self.policy.volatile_ttl;
        let k = key.clone();
        if let Some(page) = self
            .lookup("history", move |store| {
                let row = store.get_acct_history(chain, &k.0, &k.1, &k.2)?;
                Ok(row
                    .filter(|(r, is_final)| *is_final || r.is_fresh(ttl))
                    .map(|(r, _)| r.value))
            })
            .await
        {
            return Ok(page);
        }
        let page = self.inner.history(address, token, cursor).await?;
        let is_final = self.page_final(&page).await;
        let p = page.clone();
        self.save("history", move |store| {
            store.put_acct_history([chain, &key.0, &key.1, &key.2], &p, is_final)
        })
        .await;
        Ok(page)
    }

    async fn tx(&self, hash: &str) -> Result<AccountTx> {
        let chain = self.inner.chain();
        let hash = normalize_tx_hash(chain, hash)?;
        let chain_key = chain.as_str();
        let k = hash.clone();
        if let Some(tx) = self
            .lookup("tx", move |store| {
                Ok(store.get_acct_tx(chain_key, &k)?.map(|r| r.value))
            })
            .await
        {
            return Ok(tx);
        }
        let tx = self.inner.tx(&hash).await?;
        let deep = match &tx.block {
            Some(b) => self.is_deep(b.height).await,
            None => false,
        };
        if deep {
            let t = tx.clone();
            self.save("tx", move |store| store.put_acct_tx(chain_key, &hash, &t))
                .await;
        }
        Ok(tx)
    }

    async fn recent(&self, address: &Address, cursor: Option<&str>) -> Result<HistoryPage> {
        let chain = self.chain_key();
        let key = (
            address.as_str().to_owned(),
            cursor.unwrap_or("").trim().to_owned(),
        );
        let ttl = self.policy.volatile_ttl;
        let k = key.clone();
        if let Some(page) = self
            .lookup("recent", move |store| {
                let row = store.get_acct_recent(chain, &k.0, &k.1)?;
                Ok(row.filter(|r| r.is_fresh(ttl)).map(|r| r.value))
            })
            .await
        {
            return Ok(page);
        }
        let page = self.inner.recent(address, cursor).await?;
        let p = page.clone();
        self.save("recent", move |store| {
            store.put_acct_recent(chain, &key.0, &key.1, &p)
        })
        .await;
        Ok(page)
    }

    /// Current balances change all the time: never cached.
    async fn token_balances(&self, address: &Address) -> Result<Vec<TokenBalance>> {
        self.inner.token_balances(address).await
    }
}

#[cfg(test)]
mod tests;
