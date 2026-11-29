//! Account-chain (Ethereum, Tron) data access, independent of the source.
//!
//! Tracing on an account chain follows an address's own history of one asset in chain
//! order (ADR-0012): the trace engine pages through [`AccountProvider::history`] from the
//! oldest movement, rebuilding the balance so it can tell which outgoing transfers carried
//! the traced funds.

use async_trait::async_trait;
use ct_core::{AccountSummary, AccountTx, Address, Chain, HistoryPage, TokenBalance};

use crate::error::{ProviderError, Result};

/// Everything the account-chain tracer needs from a data source.
#[async_trait]
pub trait AccountProvider: Send + Sync {
    /// Short name for messages and provenance, e.g. "eth.blockscout.com".
    fn name(&self) -> &str;

    /// The chain this source serves.
    fn chain(&self) -> Chain;

    /// Height of the latest block.
    async fn tip_height(&self) -> Result<u64>;

    /// Facts about an address: contract or not, activity counts, native balance.
    async fn account(&self, address: &Address) -> Result<AccountSummary>;

    /// One page of the address's history of one asset, **oldest first**: transfers of the
    /// native coin (`token: None`; top-level and internal transfers, plus the fees the address
    /// paid) or of one token contract. Pass the previous page's `next` to continue; `None`
    /// starts at the address's first movement. Failed transactions move nothing (only their
    /// fee is reported). Pages are at most a few hundred movements.
    async fn history(
        &self,
        address: &Address,
        token: Option<&Address>,
        cursor: Option<&str>,
    ) -> Result<HistoryPage>;

    /// A transaction with every value movement in it (native, internal and token transfers).
    async fn tx(&self, hash: &str) -> Result<AccountTx>;

    /// One page of the address's movements of every asset (native, internal and token
    /// transfers), **newest first**, for showing its activity. Pass the previous page's `next`
    /// to continue. Fees are not needed here (leave `fees` empty).
    async fn recent(&self, address: &Address, cursor: Option<&str>) -> Result<HistoryPage>;

    /// The address's current token balances (ERC-20, TRC-20), in the source's order, zero
    /// balances left out. Spam tokens are included: callers flag look-alikes. Sources without
    /// this answer `Unsupported`.
    async fn token_balances(&self, address: &Address) -> Result<Vec<TokenBalance>> {
        Err(ProviderError::Unsupported(format!(
            "{} does not list token balances of {address}",
            self.name()
        )))
    }
}

/// Validate a transaction hash for `chain` and return it normalised: Ethereum `0x` + 64
/// lowercase hex; Tron 64 lowercase hex (no prefix).
pub fn normalize_tx_hash(chain: Chain, hash: &str) -> Result<String> {
    let t = hash.trim();
    let body = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    if body.len() != 64 || !body.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ProviderError::InvalidInput(format!(
            "not a transaction hash (expected 64 hex characters): {hash}"
        )));
    }
    let body = body.to_ascii_lowercase();
    match chain {
        Chain::Ethereum => Ok(format!("0x{body}")),
        Chain::Tron => Ok(body),
        Chain::Bitcoin => Err(ProviderError::InvalidInput(
            "Bitcoin is not an account chain".into(),
        )),
    }
}

/// Fails unless `address` is on `chain`.
pub fn require_chain(chain: Chain, address: &Address) -> Result<()> {
    if address.chain() == chain {
        Ok(())
    } else {
        Err(ProviderError::InvalidInput(format!(
            "{address} is a {} address, not {chain}",
            address.chain()
        )))
    }
}

/// Tries each provider in order, moving on only for failures another source might not have
/// (rate limits, outages, bad responses, a call or cursor the source does not support).
/// "Not found" and invalid input are returned as-is.
///
/// History cursors belong to the source that issued them (each adapter tags its cursors and
/// answers another source's cursor with [`ProviderError::Unsupported`]), so a continuation is
/// answered by the source that started it.
pub struct FallbackAccount {
    providers: Vec<Box<dyn AccountProvider>>,
    /// Order in which `account` asks the providers (another source may count activity
    /// better than the one that is best for history).
    account_order: Vec<usize>,
    /// Until when each provider is skipped after it failed (rate limited, down, blocked).
    cooldown: Vec<std::sync::Mutex<Option<std::time::Instant>>>,
}

impl FallbackAccount {
    /// Panics if `providers` is empty or serves more than one chain.
    pub fn new(providers: Vec<Box<dyn AccountProvider>>) -> Self {
        assert!(!providers.is_empty(), "at least one provider is required");
        let chain = providers[0].chain();
        assert!(
            providers.iter().all(|p| p.chain() == chain),
            "all providers must serve the same chain"
        );
        let cooldown = providers
            .iter()
            .map(|_| std::sync::Mutex::new(None))
            .collect();
        FallbackAccount {
            account_order: (0..providers.len()).collect(),
            providers,
            cooldown,
        }
    }

    /// Ask the providers for [`AccountProvider::account`] in this order (indexes into the
    /// list given to [`FallbackAccount::new`]; providers left out are tried last, in order).
    pub fn with_account_order(mut self, order: &[usize]) -> Self {
        let mut o: Vec<usize> = order
            .iter()
            .copied()
            .filter(|&i| i < self.providers.len())
            .collect();
        o.dedup();
        for i in 0..self.providers.len() {
            if !o.contains(&i) {
                o.push(i);
            }
        }
        self.account_order = o;
        self
    }

    /// `preferred` with the providers cooling down moved to the end: they are tried last, not
    /// skipped, because the others may not offer the call at all (Tronscan has no history; a
    /// rate-limited TronGrid is then still the only source that can answer).
    fn order(&self, preferred: &[usize]) -> Vec<usize> {
        let now = std::time::Instant::now();
        let (ready, cooling): (Vec<usize>, Vec<usize>) = preferred.iter().partition(|&&i| {
            self.cooldown[i]
                .lock()
                .map(|c| c.is_none_or(|t| t <= now))
                .unwrap_or(true)
        });
        ready.into_iter().chain(cooling).collect()
    }

    fn failed(&self, i: usize, e: &ProviderError) {
        // A call the source does not offer says nothing about its health.
        if matches!(e, ProviderError::Unsupported(_)) {
            return;
        }
        if let Ok(mut c) = self.cooldown[i].lock() {
            *c = Some(std::time::Instant::now() + crate::bitcoin::PROVIDER_COOLDOWN);
        }
    }

    fn default_order(&self) -> Vec<usize> {
        (0..self.providers.len()).collect()
    }
}

macro_rules! try_each_account {
    ($self:ident, $order:expr, |$p:ident| $call:expr) => {{
        let mut last_err = None;
        for i in $self.order(&$order) {
            let $p = &$self.providers[i];
            match $call.await {
                Ok(v) => return Ok(v),
                Err(e) if e.should_fall_back() => {
                    if !matches!(e, ProviderError::Unsupported(_)) {
                        tracing::warn!(provider = $p.name(), error = %e, "falling back");
                    }
                    $self.failed(i, &e);
                    // "Not offered here" says less than a real failure of another source.
                    let keep = matches!(e, ProviderError::Unsupported(_))
                        && last_err
                            .as_ref()
                            .is_some_and(|p| !matches!(p, ProviderError::Unsupported(_)));
                    if !keep {
                        last_err = Some(e);
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Err(last_err.expect("providers is non-empty"))
    }};
}

#[async_trait]
impl AccountProvider for FallbackAccount {
    fn name(&self) -> &str {
        self.providers[0].name()
    }

    fn chain(&self) -> Chain {
        self.providers[0].chain()
    }

    async fn tip_height(&self) -> Result<u64> {
        try_each_account!(self, self.default_order(), |p| p.tip_height())
    }

    async fn account(&self, address: &Address) -> Result<AccountSummary> {
        try_each_account!(self, self.account_order, |p| p.account(address))
    }

    async fn history(
        &self,
        address: &Address,
        token: Option<&Address>,
        cursor: Option<&str>,
    ) -> Result<HistoryPage> {
        try_each_account!(self, self.default_order(), |p| p
            .history(address, token, cursor))
    }

    async fn tx(&self, hash: &str) -> Result<AccountTx> {
        try_each_account!(self, self.default_order(), |p| p.tx(hash))
    }

    async fn recent(&self, address: &Address, cursor: Option<&str>) -> Result<HistoryPage> {
        try_each_account!(self, self.default_order(), |p| p.recent(address, cursor))
    }

    async fn token_balances(&self, address: &Address) -> Result<Vec<TokenBalance>> {
        try_each_account!(self, self.default_order(), |p| p.token_balances(address))
    }
}

/// An account provider that ends every request with [`ProviderError::Cancelled`] once `stop`
/// is set, including requests already in flight: how a running trace is stopped (it then
/// reports what it found so far). The account-chain twin of [`crate::bitcoin::Stoppable`].
pub struct Stoppable<'a> {
    inner: &'a dyn AccountProvider,
    stop: &'a std::sync::atomic::AtomicBool,
}

impl<'a> Stoppable<'a> {
    pub fn new(inner: &'a dyn AccountProvider, stop: &'a std::sync::atomic::AtomicBool) -> Self {
        Stoppable { inner, stop }
    }

    fn stopped(&self) -> bool {
        self.stop.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Run `call` until it finishes or `stop` is set (checked every 50 ms), whichever is
    /// first. Any error once stopped is reported as `Cancelled`, not as a data error.
    async fn guard<T>(&self, call: impl std::future::Future<Output = Result<T>>) -> Result<T> {
        if self.stopped() {
            return Err(ProviderError::Cancelled);
        }
        let watch = async {
            while !self.stopped() {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        };
        tokio::select! {
            r = call => match r {
                Err(_) if self.stopped() => Err(ProviderError::Cancelled),
                r => r,
            },
            () = watch => Err(ProviderError::Cancelled),
        }
    }
}

#[async_trait]
impl AccountProvider for Stoppable<'_> {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn chain(&self) -> Chain {
        self.inner.chain()
    }

    async fn tip_height(&self) -> Result<u64> {
        self.guard(self.inner.tip_height()).await
    }

    async fn account(&self, address: &Address) -> Result<AccountSummary> {
        self.guard(self.inner.account(address)).await
    }

    async fn history(
        &self,
        address: &Address,
        token: Option<&Address>,
        cursor: Option<&str>,
    ) -> Result<HistoryPage> {
        self.guard(self.inner.history(address, token, cursor)).await
    }

    async fn tx(&self, hash: &str) -> Result<AccountTx> {
        self.guard(self.inner.tx(hash)).await
    }

    async fn recent(&self, address: &Address, cursor: Option<&str>) -> Result<HistoryPage> {
        self.guard(self.inner.recent(address, cursor)).await
    }

    async fn token_balances(&self, address: &Address) -> Result<Vec<TokenBalance>> {
        self.guard(self.inner.token_balances(address)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tx_hashes_per_chain() {
        let h = "AB".repeat(32);
        assert_eq!(
            normalize_tx_hash(Chain::Ethereum, &h).unwrap(),
            format!("0x{}", "ab".repeat(32))
        );
        assert_eq!(
            normalize_tx_hash(Chain::Ethereum, &format!("0x{h}")).unwrap(),
            format!("0x{}", "ab".repeat(32))
        );
        assert_eq!(normalize_tx_hash(Chain::Tron, &h).unwrap(), "ab".repeat(32));
        assert!(normalize_tx_hash(Chain::Tron, "0x1234").is_err());
        assert!(normalize_tx_hash(Chain::Bitcoin, &h).is_err());
    }

    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    /// Answers `tip_height` with its number or fails as configured; counts calls.
    struct Fake {
        name: &'static str,
        tip: std::result::Result<u64, fn() -> ProviderError>,
        delay: Duration,
        calls: AtomicUsize,
    }

    fn fake(name: &'static str, tip: std::result::Result<u64, fn() -> ProviderError>) -> Arc<Fake> {
        Arc::new(Fake {
            name,
            tip,
            delay: Duration::ZERO,
            calls: AtomicUsize::new(0),
        })
    }

    struct Shared(Arc<Fake>);

    #[async_trait]
    impl AccountProvider for Shared {
        fn name(&self) -> &str {
            self.0.name
        }
        fn chain(&self) -> Chain {
            Chain::Tron
        }
        async fn tip_height(&self) -> Result<u64> {
            self.0.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.0.delay).await;
            self.0.tip.map_err(|e| e())
        }
        async fn account(&self, _: &Address) -> Result<AccountSummary> {
            Err(ProviderError::NotFound("x".into()))
        }
        async fn history(
            &self,
            _: &Address,
            _: Option<&Address>,
            _: Option<&str>,
        ) -> Result<HistoryPage> {
            Ok(HistoryPage::default())
        }
        async fn tx(&self, _: &str) -> Result<AccountTx> {
            Err(ProviderError::NotFound("x".into()))
        }
        async fn recent(&self, _: &Address, _: Option<&str>) -> Result<HistoryPage> {
            Ok(HistoryPage::default())
        }
    }

    fn calls(f: &Fake) -> usize {
        f.calls.load(Ordering::SeqCst)
    }

    fn unavailable() -> ProviderError {
        ProviderError::Unavailable {
            source_name: "a".into(),
            detail: "down".into(),
        }
    }

    fn unsupported() -> ProviderError {
        ProviderError::Unsupported("a".into())
    }

    fn not_found() -> ProviderError {
        ProviderError::NotFound("x".into())
    }

    #[tokio::test]
    async fn falls_back_and_cools_down_a_failing_source() {
        let (a, b) = (fake("a", Err(unavailable)), fake("b", Ok(7)));
        let f = FallbackAccount::new(vec![
            Box::new(Shared(a.clone())),
            Box::new(Shared(b.clone())),
        ]);
        assert_eq!(f.tip_height().await.unwrap(), 7);
        assert_eq!(f.tip_height().await.unwrap(), 7);
        // The failing source is skipped while it cools down.
        assert_eq!((calls(&a), calls(&b)), (1, 2));
        assert_eq!(f.name(), "a");
        assert_eq!(f.chain(), Chain::Tron);
    }

    #[tokio::test]
    async fn unsupported_falls_back_without_cooling_down() {
        let (a, b) = (fake("a", Err(unsupported)), fake("b", Ok(7)));
        let f = FallbackAccount::new(vec![
            Box::new(Shared(a.clone())),
            Box::new(Shared(b.clone())),
        ]);
        f.tip_height().await.unwrap();
        f.tip_height().await.unwrap();
        // Asked again: "not supported" says nothing about the source's health.
        assert_eq!((calls(&a), calls(&b)), (2, 2));
    }

    /// Fails its first `tip_height`, then answers 7.
    struct Flaky(AtomicUsize);

    #[async_trait]
    impl AccountProvider for Flaky {
        fn name(&self) -> &str {
            "flaky"
        }
        fn chain(&self) -> Chain {
            Chain::Tron
        }
        async fn tip_height(&self) -> Result<u64> {
            match self.0.fetch_add(1, Ordering::SeqCst) {
                0 => Err(unavailable()),
                _ => Ok(7),
            }
        }
        async fn account(&self, _: &Address) -> Result<AccountSummary> {
            Err(not_found())
        }
        async fn history(
            &self,
            _: &Address,
            _: Option<&Address>,
            _: Option<&str>,
        ) -> Result<HistoryPage> {
            Ok(HistoryPage::default())
        }
        async fn tx(&self, _: &str) -> Result<AccountTx> {
            Err(not_found())
        }
        async fn recent(&self, _: &Address, _: Option<&str>) -> Result<HistoryPage> {
            Ok(HistoryPage::default())
        }
    }

    /// TronGrid rate-limited once must still answer history: Tronscan has none. (A trace once
    /// lost every branch to "not supported by Tronscan" after one TronGrid failure.)
    #[tokio::test]
    async fn a_cooling_source_is_tried_when_the_others_do_not_offer_the_call() {
        let only = fake("tronscan", Err(unsupported));
        let f = FallbackAccount::new(vec![
            Box::new(Flaky(AtomicUsize::new(0))),
            Box::new(Shared(only.clone())),
        ]);
        // The real failure is reported, not the other source's "not supported".
        assert!(matches!(
            f.tip_height().await,
            Err(ProviderError::Unavailable { .. })
        ));
        // Cooling down, but the only source that can answer: tried after the other.
        assert_eq!(f.tip_height().await.unwrap(), 7);
        assert_eq!(calls(&only), 2);
    }

    #[tokio::test]
    async fn not_found_is_returned_as_is() {
        let (a, b) = (fake("a", Err(not_found)), fake("b", Ok(7)));
        let f = FallbackAccount::new(vec![
            Box::new(Shared(a.clone())),
            Box::new(Shared(b.clone())),
        ]);
        assert!(matches!(
            f.tip_height().await,
            Err(ProviderError::NotFound(_))
        ));
        assert_eq!(calls(&b), 0);
    }

    #[test]
    fn account_order_puts_listed_providers_first() {
        let f = FallbackAccount::new(vec![
            Box::new(Shared(fake("a", Ok(1)))),
            Box::new(Shared(fake("b", Ok(2)))),
            Box::new(Shared(fake("c", Ok(3)))),
        ])
        .with_account_order(&[2, 9]);
        assert_eq!(f.account_order, vec![2, 0, 1]);
    }

    #[tokio::test]
    async fn stop_ends_a_request_in_flight() {
        let slow = Arc::new(Fake {
            name: "slow",
            tip: Ok(1),
            delay: Duration::from_secs(30),
            calls: AtomicUsize::new(0),
        });
        let inner = Shared(slow);
        let stop = AtomicBool::new(false);
        let p = Stoppable::new(&inner, &stop);
        let start = std::time::Instant::now();
        let (r, ()) = tokio::join!(p.tip_height(), async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            stop.store(true, Ordering::Relaxed);
        });
        assert!(matches!(r, Err(ProviderError::Cancelled)), "{r:?}");
        assert!(start.elapsed() < Duration::from_secs(2));
        // Once stopped, nothing more is asked.
        assert!(matches!(
            p.tip_height().await,
            Err(ProviderError::Cancelled)
        ));
    }
}
