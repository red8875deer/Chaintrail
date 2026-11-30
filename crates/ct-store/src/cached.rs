//! [`CachedBitcoin`]: a caching wrapper around any [`BitcoinProvider`].

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ct_core::{Address, AddressSummary, OutputSpend, UtxoTx};
use ct_providers::bitcoin::normalize_txid;
use ct_providers::{BitcoinProvider, Result};

use crate::error::StoreError;
use crate::store::{Cached, Finality, Store};

/// Blocks behind the tip after which Bitcoin data is treated as final. Six confirmations is
/// the usual standard; no reorganisation deeper than that has happened on Bitcoin since the
/// 2013 fork.
pub const BITCOIN_SAFE_DEPTH: u64 = 6;
/// A row written before the cache recorded finality is final if it was fetched this long
/// after the newest block it refers to: by then that block was over a hundred blocks deep.
pub const SETTLED_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a fetched tip height is reused for finality decisions.
const TIP_REUSE: Duration = Duration::from_secs(30);

/// How long volatile data may be served from the cache.
#[derive(Debug, Clone)]
pub struct CachePolicy {
    /// Lifetime of data that can still change: address summaries, the newest page of an
    /// address's history, and spend status that is not yet final. Default: 10 minutes.
    /// `Duration::ZERO` disables caching of volatile data (permanent data is still cached).
    pub volatile_ttl: Duration,
    /// Lifetime of an address summary used only for its activity counts (the busy-wallet
    /// check, [`BitcoinProvider::address_activity`]): counts only grow, so an older one is a
    /// safe lower bound. Default: 7 days. Repeat traces then need no address lookups.
    pub activity_ttl: Duration,
}

impl Default for CachePolicy {
    fn default() -> Self {
        CachePolicy {
            volatile_ttl: Duration::from_secs(10 * 60),
            activity_ttl: Duration::from_secs(7 * 24 * 60 * 60),
        }
    }
}

/// Cache lookups since the wrapper was created. `tip_height` is never cached or counted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
}

/// A [`BitcoinProvider`] that answers from the local [`Store`] when it can and otherwise
/// asks `inner`, saving what it fetched.
///
/// Data at least [`BITCOIN_SAFE_DEPTH`] blocks below the tip when it was fetched is final and
/// kept forever; data nearer the tip can still be reorganised away and expires after
/// [`CachePolicy::volatile_ttl`]. A row written before the cache recorded this is final if it
/// was fetched at least [`SETTLED_AFTER`] after the blocks it refers to. Per method:
///
/// - **`tx`**: a confirmed tx is cached, final once deep; unconfirmed txs are never cached.
/// - **`outspends`**: always cached, with its fetch time. The row is *final* if it has one
///   entry per output of the cached tx with the same txid and every output is spent by a
///   confirmed tx at least the safe depth deep, or is unspent and unspendable (OP_RETURN).
///   If that tx is not cached, the row is not final. Rows that are not final expire after
///   `volatile_ttl`. A fetched list whose length does not match the cached tx is a bad
///   response: an error, never cached.
/// - **`address_activity`**: an address summary used only for its counts; cached for
///   `activity_ttl` (counts only grow).
/// - **`address_summary`**: cached for `volatile_ttl`.
/// - **`address_txs`**: the newest page (`after_txid = None`) is cached for `volatile_ttl`;
///   an older page (`Some(after_txid)`) is final once every tx on it is deep. A page is
///   stored as its list of txids, with each tx in the tx table. It is only cached when
///   every tx on it is confirmed, and it counts as a miss if any of its txs is missing from
///   the tx table.
/// - **`tip_height`**: never cached; the latest answer is reused for 30 s to decide depth.
///   When the tip cannot be fetched nothing is cached as final.
///
/// Txids are normalised with [`normalize_txid`] before being used as keys; addresses use
/// [`Address::as_str`].
///
/// The cache never makes a request fail: a database error or an undecodable row is logged
/// with `tracing::warn!` and treated as a miss, and a failed write is logged and the fetched
/// data returned anyway. Errors from `inner` are returned unchanged and never cached.
pub struct CachedBitcoin<P> {
    inner: P,
    store: Store,
    policy: CachePolicy,
    hits: AtomicU64,
    misses: AtomicU64,
    tip: Mutex<Option<(Instant, u64)>>,
}

impl<P: BitcoinProvider> CachedBitcoin<P> {
    pub fn new(inner: P, store: Store, policy: CachePolicy) -> Self {
        CachedBitcoin {
            inner,
            store,
            policy,
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            tip: Mutex::new(None),
        }
    }

    /// The tip height for depth decisions (`None` when it cannot be fetched).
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

    /// Whether data of block `height` is deep enough to be final.
    async fn is_deep(&self, height: u64) -> bool {
        self.known_tip()
            .await
            .is_some_and(|tip| height.saturating_add(BITCOIN_SAFE_DEPTH) <= tip)
    }

    pub fn stats(&self) -> CacheStats {
        CacheStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
        }
    }

    /// Run a cache read and count it as a hit or miss. Read errors count as misses.
    async fn lookup<T, F>(&self, what: &'static str, read: F) -> Option<T>
    where
        F: FnOnce(&Store) -> Result<Option<T>, StoreError> + Send + 'static,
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

    /// Run a cache write. Failures are logged, never returned.
    async fn save<F>(&self, what: &'static str, write: F)
    where
        F: FnOnce(&Store) -> Result<(), StoreError> + Send + 'static,
    {
        if let Err(e) = self.store.run(write).await {
            tracing::warn!(what, error = %e, "cache write failed; result not cached");
        }
    }
}

fn spent_and_confirmed(s: &OutputSpend) -> bool {
    s.spent && s.block.is_some()
}

/// Whether an outspends list is complete and settled apart from depth: one entry per output
/// of the cached tx (a short or empty list is a bad response, never final), every output
/// spent by a confirmed tx or unspent and unspendable. Final once its newest spending block
/// ([`newest_spend_block`]) is deep (see [`CachedBitcoin`]).
fn outspends_settled(spends: &[OutputSpend], tx: Option<&UtxoTx>) -> bool {
    let Some(tx) = tx else {
        return false;
    };
    tx.outputs.len() == spends.len()
        && spends
            .iter()
            .zip(&tx.outputs)
            .all(|(s, out)| spent_and_confirmed(s) || (!s.spent && !out.script_type.is_spendable()))
}

/// The newest block a spend list refers to: (height, time). `None` when nothing is spent.
fn newest_spend_block(spends: &[OutputSpend]) -> Option<(u64, u64)> {
    spends
        .iter()
        .filter_map(|s| s.block.as_ref())
        .map(|b| (b.height, b.time))
        .max()
}

/// Whether a row written before finality was recorded was fetched at least
/// [`SETTLED_AFTER`] after `block_time` (its newest block): final then (see
/// [`CachedBitcoin`]).
fn settled_by_age<T>(row: &Cached<T>, block_time: u64) -> bool {
    let after_ms = i64::try_from(
        block_time
            .saturating_mul(1000)
            .saturating_add(SETTLED_AFTER.as_millis() as u64),
    )
    .unwrap_or(i64::MAX);
    row.fetched_at >= after_ms
}

/// Whether a cached row may be served: final, still fresh, or written before finality was
/// recorded and fetched long after `newest_block_time`.
fn servable<T>(
    row: &Cached<T>,
    f: Finality,
    ttl: Duration,
    newest_block_time: Option<u64>,
) -> bool {
    match f {
        Finality::Final => true,
        Finality::NearTip => row.is_fresh(ttl),
        Finality::Unknown => {
            row.is_fresh(ttl) || newest_block_time.is_some_and(|t| settled_by_age(row, t))
        }
    }
}

/// A cached tx from before witness scripts were stored: it has a P2WSH input without one.
fn missing_witness(tx: &UtxoTx) -> bool {
    tx.inputs
        .iter()
        .any(|i| i.script_type == Some(ct_core::ScriptType::P2wsh) && i.witness_script.is_none())
}

/// The cache key and value for a fetched tx, if it may be cached (confirmed, valid txid).
fn cacheable(tx: &UtxoTx) -> Option<(String, UtxoTx)> {
    tx.block.as_ref()?;
    let txid = normalize_txid(&tx.txid).ok()?;
    Some((txid, tx.clone()))
}

/// Read a cached tx for serving: `None` if missing, not servable, or (rows saved before
/// witness scripts were kept) a P2WSH input lacks its witness script.
fn servable_tx(store: &Store, txid: &str, ttl: Duration) -> Result<Option<UtxoTx>, StoreError> {
    Ok(store
        .get_tx(txid)?
        .filter(|(row, f)| {
            let block_time = row.value.block.as_ref().map(|b| b.time);
            servable(row, *f, ttl, block_time) && !missing_witness(&row.value)
        })
        .map(|(row, _)| row.value))
}

#[async_trait]
impl<P: BitcoinProvider> BitcoinProvider for CachedBitcoin<P> {
    fn name(&self) -> &str {
        self.inner.name()
    }

    async fn tip_height(&self) -> Result<u64> {
        let tip = self.inner.tip_height().await?;
        self.remember_tip(tip);
        Ok(tip)
    }

    async fn address_summary(&self, address: &Address) -> Result<AddressSummary> {
        let key = address.as_str().to_owned();
        let ttl = self.policy.volatile_ttl;
        let k = key.clone();
        let cached = self
            .lookup("address_summary", move |store| {
                let row = store.get_address_summary(&k)?;
                Ok(row.filter(|r| r.is_fresh(ttl)).map(|r| r.value))
            })
            .await;
        if let Some(summary) = cached {
            return Ok(summary);
        }

        let summary = self.inner.address_summary(address).await?;
        let s = summary.clone();
        self.save("address_summary", move |store| {
            store.put_address_summary(&key, &s)
        })
        .await;
        Ok(summary)
    }

    async fn address_activity(&self, address: &Address) -> Result<AddressSummary> {
        let key = address.as_str().to_owned();
        let ttl = self.policy.activity_ttl;
        let k = key.clone();
        let cached = self
            .lookup("address_summary", move |store| {
                let row = store.get_address_summary(&k)?;
                Ok(row.filter(|r| r.is_fresh(ttl)).map(|r| r.value))
            })
            .await;
        if let Some(summary) = cached {
            return Ok(summary);
        }
        let summary = self.inner.address_summary(address).await?;
        let s = summary.clone();
        self.save("address_summary", move |store| {
            store.put_address_summary(&key, &s)
        })
        .await;
        Ok(summary)
    }

    async fn address_txs(
        &self,
        address: &Address,
        after_txid: Option<&str>,
    ) -> Result<Vec<UtxoTx>> {
        let after = after_txid.map(normalize_txid).transpose()?;
        // Older pages are settled history; only the newest page can change.
        let ttl = after.is_none().then_some(self.policy.volatile_ttl);
        let key = address.as_str().to_owned();
        let after_key = after.clone().unwrap_or_default();

        let volatile = self.policy.volatile_ttl;
        let (k, a) = (key.clone(), after_key.clone());
        let cached = self
            .lookup("address_txs", move |store| {
                let Some((page, f)) = store.get_address_page(&k, &a)? else {
                    return Ok(None);
                };
                // The newest page can always gain transactions: only served while fresh.
                if ttl.is_some() && !page.is_fresh(volatile) {
                    return Ok(None);
                }
                let mut txs = Vec::with_capacity(page.value.len());
                for txid in &page.value {
                    match store.get_tx(txid)? {
                        Some((row, _)) => txs.push(row.value),
                        None => return Ok(None),
                    }
                }
                // An older page: final once every tx on it was deep when it was fetched.
                let newest = txs
                    .iter()
                    .filter_map(|t| t.block.as_ref())
                    .map(|b| b.time)
                    .max();
                Ok(servable(&page, f, volatile, newest).then_some(txs))
            })
            .await;
        if let Some(txs) = cached {
            return Ok(txs);
        }

        let txs = self.inner.address_txs(address, after.as_deref()).await?;
        match txs.iter().map(cacheable).collect::<Option<Vec<_>>>() {
            Some(entries) => {
                let mut rows = Vec::with_capacity(entries.len());
                for (id, tx) in entries {
                    let height = tx.block.as_ref().map_or(u64::MAX, |b| b.height);
                    let f = Finality::of(self.is_deep(height).await);
                    rows.push((id, tx, f));
                }
                let all_final = !rows.is_empty() && rows.iter().all(|r| r.2 == Finality::Final);
                self.save("address_txs", move |store| {
                    store.put_address_page(&key, &after_key, &rows, Finality::of(all_final))
                })
                .await;
            }
            None => tracing::debug!(
                address = %address,
                "address page has an unconfirmed or malformed tx; not cached"
            ),
        }
        Ok(txs)
    }

    async fn tx(&self, txid: &str) -> Result<UtxoTx> {
        let txid = normalize_txid(txid)?;
        let k = txid.clone();
        let ttl = self.policy.volatile_ttl;
        if let Some(tx) = self
            .lookup("tx", move |store| servable_tx(store, &k, ttl))
            .await
        {
            return Ok(tx);
        }

        let tx = self.inner.tx(&txid).await?;
        if let Some((key, t)) = cacheable(&tx) {
            let height = t.block.as_ref().map_or(u64::MAX, |b| b.height);
            let f = Finality::of(self.is_deep(height).await);
            self.save("tx", move |store| store.put_tx(&key, &t, f))
                .await;
        }
        Ok(tx)
    }

    async fn outspends(&self, txid: &str) -> Result<Vec<OutputSpend>> {
        let txid = normalize_txid(txid)?;
        let ttl = self.policy.volatile_ttl;
        let k = txid.clone();
        let cached = self
            .lookup("outspends", move |store| {
                let Some((row, f)) = store.get_outspends(&k)? else {
                    return Ok(None);
                };
                if f != Finality::Unknown {
                    return Ok(servable(&row, f, ttl, None).then_some(row.value));
                }
                // Written before finality was recorded: final if complete and settled.
                let tx = store.get_tx(&k)?.map(|(r, _)| r.value);
                let newest = newest_spend_block(&row.value)
                    .map(|(_, time)| time)
                    .or_else(|| tx.as_ref().and_then(|t| t.block.as_ref()).map(|b| b.time));
                let settled = outspends_settled(&row.value, tx.as_ref())
                    && newest.is_some_and(|t| settled_by_age(&row, t));
                Ok((row.is_fresh(ttl) || settled).then_some(row.value))
            })
            .await;
        if let Some(spends) = cached {
            return Ok(spends);
        }

        let spends = self.inner.outspends(&txid).await?;
        // A list that does not match the transaction's outputs is a bad response: report it
        // and keep it out of the cache.
        let k = txid.clone();
        // A plain read: not a cache lookup of its own (it does not count as a hit or miss).
        let tx = match self.store.run(move |store| store.get_tx(&k)).await {
            Ok(row) => row.map(|(r, _)| r.value),
            Err(_) => None,
        };
        if let Some(tx) = &tx
            && tx.outputs.len() != spends.len()
        {
            return Err(ct_providers::ProviderError::BadResponse {
                source_name: self.inner.name().to_string(),
                detail: format!(
                    "{} spend records for {} outputs of {txid}",
                    spends.len(),
                    tx.outputs.len()
                ),
            });
        }
        let deep = outspends_settled(&spends, tx.as_ref())
            && match newest_spend_block(&spends) {
                Some((height, _)) => self.is_deep(height).await,
                // Nothing spent (only unspendable outputs): final once the tx itself is deep.
                None => match tx.as_ref().and_then(|t| t.block.as_ref()) {
                    Some(b) => self.is_deep(b.height).await,
                    None => false,
                },
            };
        let s = spends.clone();
        let f = Finality::of(deep);
        self.save("outspends", move |store| store.put_outspends(&txid, &s, f))
            .await;
        Ok(spends)
    }
}

#[cfg(test)]
mod tests;
