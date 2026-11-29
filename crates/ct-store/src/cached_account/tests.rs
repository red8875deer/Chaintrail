use std::collections::HashMap;
use std::sync::atomic::AtomicUsize;

use ct_core::{Amount, Asset, BlockRef, FeePayment, Transfer, TransferKind};
use ct_providers::ProviderError;

use super::*;

const ADDR: &str = "0xd8da6bf26964af9d7eed9e03e53415d37aa96045";
const OTHER: &str = "0x0000000000000000000000000000000000000001";
const LONG: Duration = Duration::from_secs(3600);
const TIP: u64 = 1_000_000;

/// Serves hand-built data and counts calls per method.
#[derive(Default)]
struct Fake {
    txs: HashMap<String, AccountTx>,
    /// Keyed by (token or "", cursor or "").
    pages: HashMap<(String, String), HistoryPage>,
    recent: HashMap<String, HistoryPage>,
    summary: Option<AccountSummary>,
    tip_fails: bool,
    calls: Calls,
}

#[derive(Default)]
struct Calls {
    tip: AtomicUsize,
    account: AtomicUsize,
    history: AtomicUsize,
    tx: AtomicUsize,
    recent: AtomicUsize,
}

fn count(c: &AtomicUsize) -> usize {
    c.load(Ordering::SeqCst)
}

fn bump(c: &AtomicUsize) {
    c.fetch_add(1, Ordering::SeqCst);
}

fn not_found() -> ProviderError {
    ProviderError::NotFound("x".into())
}

#[async_trait]
impl AccountProvider for Fake {
    fn name(&self) -> &str {
        "fake"
    }
    fn chain(&self) -> Chain {
        Chain::Ethereum
    }
    async fn tip_height(&self) -> Result<u64> {
        bump(&self.calls.tip);
        if self.tip_fails {
            Err(ProviderError::Unavailable {
                source_name: "fake".into(),
                detail: "down".into(),
            })
        } else {
            Ok(TIP)
        }
    }
    async fn account(&self, _: &Address) -> Result<AccountSummary> {
        bump(&self.calls.account);
        self.summary.clone().ok_or_else(not_found)
    }
    async fn history(
        &self,
        _: &Address,
        token: Option<&Address>,
        cursor: Option<&str>,
    ) -> Result<HistoryPage> {
        bump(&self.calls.history);
        let key = (
            token.map(|t| t.as_str().to_string()).unwrap_or_default(),
            cursor.unwrap_or("").to_string(),
        );
        self.pages.get(&key).cloned().ok_or_else(not_found)
    }
    async fn tx(&self, hash: &str) -> Result<AccountTx> {
        bump(&self.calls.tx);
        self.txs.get(hash).cloned().ok_or_else(not_found)
    }
    async fn recent(&self, _: &Address, cursor: Option<&str>) -> Result<HistoryPage> {
        bump(&self.calls.recent);
        self.recent
            .get(cursor.unwrap_or(""))
            .cloned()
            .ok_or_else(not_found)
    }
}

fn addr(a: &str) -> Address {
    Address::parse(Chain::Ethereum, a).unwrap()
}

fn hash(n: u8) -> String {
    format!("0x{:064x}", 0xab00 + u32::from(n))
}

fn transfer(n: u8, height: u64) -> Transfer {
    let eth = Asset::native(Chain::Ethereum);
    Transfer {
        tx_hash: hash(n),
        index: 0,
        block_height: height,
        tx_index: 3,
        time: 1_700_000_000,
        from: addr(OTHER),
        to: addr(ADDR),
        amount: Amount::new(5, eth.decimals),
        asset: eth,
        kind: TransferKind::Native,
    }
}

fn page(heights: &[u64], next: Option<&str>) -> HistoryPage {
    HistoryPage {
        transfers: heights
            .iter()
            .enumerate()
            .map(|(i, h)| transfer(i as u8, *h))
            .collect(),
        fees: vec![],
        next: next.map(str::to_string),
    }
}

fn tx(n: u8, height: Option<u64>) -> AccountTx {
    AccountTx {
        chain: Chain::Ethereum,
        hash: hash(n),
        block: height.map(|height| BlockRef {
            height,
            hash: "0x".to_string() + &"00".repeat(32),
            time: 1_700_000_000,
        }),
        tx_index: 3,
        from: addr(OTHER),
        to: Some(addr(ADDR)),
        success: true,
        fee: 21_000,
        method: None,
        transfers: vec![transfer(n, height.unwrap_or(0))],
    }
}

fn cached(fake: Fake, ttl: Duration) -> CachedAccount<Fake> {
    CachedAccount::new(
        fake,
        Store::open_in_memory().unwrap(),
        CachePolicy {
            volatile_ttl: ttl,
            activity_ttl: ttl,
        },
    )
}

fn stats(hits: u64, misses: u64) -> CacheStats {
    CacheStats { hits, misses }
}

const DEEP: u64 = TIP - ETHEREUM_SAFE_DEPTH;
const SHALLOW: u64 = TIP - ETHEREUM_SAFE_DEPTH + 1;

#[tokio::test]
async fn deep_transactions_are_kept_forever() {
    let mut fake = Fake::default();
    fake.txs.insert(hash(1), tx(1, Some(DEEP)));
    let c = cached(fake, Duration::ZERO);
    assert_eq!(c.tx(&hash(1)).await.unwrap(), tx(1, Some(DEEP)));
    // Another spelling of the same hash hits the same key, even with TTL 0.
    let upper = hash(1).to_uppercase().replace("0X", "0x");
    assert_eq!(c.tx(&upper).await.unwrap(), tx(1, Some(DEEP)));
    assert_eq!(count(&c.inner.calls.tx), 1);
    assert_eq!(c.stats(), stats(1, 1));
    assert_eq!(c.name(), "fake");
    assert_eq!(c.chain(), Chain::Ethereum);
}

#[tokio::test]
async fn recent_and_unconfirmed_transactions_are_fetched_again() {
    let mut fake = Fake::default();
    fake.txs.insert(hash(1), tx(1, Some(SHALLOW)));
    fake.txs.insert(hash(2), tx(2, None));
    let c = cached(fake, LONG);
    for _ in 0..2 {
        c.tx(&hash(1)).await.unwrap();
        c.tx(&hash(2)).await.unwrap();
    }
    assert_eq!(count(&c.inner.calls.tx), 4);
    // The tip was fetched once and reused.
    assert_eq!(count(&c.inner.calls.tip), 1);
}

#[tokio::test]
async fn nothing_is_final_without_a_tip() {
    let mut fake = Fake {
        tip_fails: true,
        ..Fake::default()
    };
    fake.txs.insert(hash(1), tx(1, Some(DEEP - 1000)));
    let c = cached(fake, LONG);
    c.tx(&hash(1)).await.unwrap();
    c.tx(&hash(1)).await.unwrap();
    assert_eq!(count(&c.inner.calls.tx), 2);
}

#[tokio::test]
async fn final_history_pages_survive_the_ttl() {
    let mut fake = Fake::default();
    fake.pages.insert(
        (String::new(), String::new()),
        page(&[10, DEEP], Some("c:1")),
    );
    fake.pages.insert(
        (String::new(), "c:1".into()),
        page(&[DEEP + 1], Some("c:2")),
    );
    fake.pages
        .insert((String::new(), "c:2".into()), page(&[TIP], None));
    let c = cached(fake, Duration::ZERO);
    let a = addr(ADDR);
    for _ in 0..2 {
        c.history(&a, None, None).await.unwrap();
        c.history(&a, None, Some("c:1")).await.unwrap();
        c.history(&a, None, Some("c:2")).await.unwrap();
    }
    // First page: final (newest movement deep, another page follows). Second: its newest
    // movement is within the safe depth. Last: never final.
    assert_eq!(count(&c.inner.calls.history), 5);
}

#[tokio::test]
async fn volatile_pages_are_served_within_the_ttl() {
    let mut fake = Fake::default();
    fake.pages
        .insert((String::new(), String::new()), page(&[TIP], None));
    let token = addr(OTHER);
    fake.pages
        .insert((token.as_str().into(), String::new()), page(&[5], None));
    let c = cached(fake, LONG);
    let a = addr(ADDR);
    let native = c.history(&a, None, None).await.unwrap();
    assert_eq!(c.history(&a, None, None).await.unwrap(), native);
    // Each asset has its own pages.
    let t = c.history(&a, Some(&token), None).await.unwrap();
    assert_ne!(t, native);
    assert_eq!(c.history(&a, Some(&token), None).await.unwrap(), t);
    assert_eq!(count(&c.inner.calls.history), 2);
    assert_eq!(c.stats(), stats(2, 2));
}

#[tokio::test]
async fn an_empty_page_is_never_final() {
    let mut fake = Fake::default();
    fake.pages
        .insert((String::new(), String::new()), page(&[], Some("c:1")));
    let c = cached(fake, Duration::ZERO);
    let a = addr(ADDR);
    c.history(&a, None, None).await.unwrap();
    c.history(&a, None, None).await.unwrap();
    assert_eq!(count(&c.inner.calls.history), 2);
}

#[tokio::test]
async fn fees_count_as_movements_for_finality() {
    let mut fake = Fake::default();
    let mut p = page(&[DEEP - 5], Some("c:1"));
    p.fees.push(FeePayment {
        tx_hash: hash(9),
        block_height: SHALLOW,
        tx_index: 0,
        time: 1,
        payer: addr(ADDR),
        amount: 1,
    });
    fake.pages.insert((String::new(), String::new()), p);
    let c = cached(fake, Duration::ZERO);
    let a = addr(ADDR);
    c.history(&a, None, None).await.unwrap();
    c.history(&a, None, None).await.unwrap();
    assert_eq!(count(&c.inner.calls.history), 2);
}

#[tokio::test]
async fn account_and_recent_expire() {
    let summary = AccountSummary {
        address: addr(ADDR),
        is_contract: false,
        contract_name: None,
        tx_count: 3,
        token_transfer_count: 1,
        balance: 7,
        first_seen: None,
        last_seen: None,
    };
    let mut fake = Fake {
        summary: Some(summary.clone()),
        ..Fake::default()
    };
    fake.recent
        .insert(String::new(), page(&[DEEP], Some("r:1")));
    let c = cached(fake, Duration::ZERO);
    let a = addr(ADDR);
    for _ in 0..2 {
        assert_eq!(c.account(&a).await.unwrap(), summary);
        c.recent(&a, None).await.unwrap();
    }
    assert_eq!(count(&c.inner.calls.account), 2);
    assert_eq!(count(&c.inner.calls.recent), 2);

    let mut fake = Fake {
        summary: Some(summary.clone()),
        ..Fake::default()
    };
    fake.recent
        .insert(String::new(), page(&[DEEP], Some("r:1")));
    let c = cached(fake, LONG);
    for _ in 0..2 {
        c.account(&a).await.unwrap();
        c.recent(&a, None).await.unwrap();
    }
    assert_eq!(count(&c.inner.calls.account), 1);
    assert_eq!(count(&c.inner.calls.recent), 1);
}

#[tokio::test]
async fn errors_are_not_cached() {
    let c = cached(Fake::default(), LONG);
    let a = addr(ADDR);
    assert!(c.history(&a, None, None).await.is_err());
    assert!(c.history(&a, None, None).await.is_err());
    assert!(c.tx(&hash(1)).await.is_err());
    assert!(c.tx(&hash(1)).await.is_err());
    assert_eq!(count(&c.inner.calls.history), 2);
    assert_eq!(count(&c.inner.calls.tx), 2);
    // Malformed hashes are refused before any lookup.
    assert!(matches!(
        c.tx("0x12").await,
        Err(ProviderError::InvalidInput(_))
    ));
    assert_eq!(count(&c.inner.calls.tx), 2);
}

#[tokio::test]
async fn tip_height_is_never_cached() {
    let c = cached(Fake::default(), LONG);
    assert_eq!(c.tip_height().await.unwrap(), TIP);
    assert_eq!(c.tip_height().await.unwrap(), TIP);
    assert_eq!(count(&c.inner.calls.tip), 2);
    assert_eq!(c.stats(), CacheStats::default());
}

#[tokio::test]
async fn corrupt_rows_are_misses() {
    let mut fake = Fake::default();
    fake.txs.insert(hash(1), tx(1, Some(DEEP)));
    let c = cached(fake, LONG);
    c.tx(&hash(1)).await.unwrap();
    c.store
        .execute_for_test("UPDATE acct_tx SET json = '{not json'");
    assert_eq!(c.tx(&hash(1)).await.unwrap(), tx(1, Some(DEEP)));
    assert_eq!(count(&c.inner.calls.tx), 2);
}

#[test]
fn safe_depths() {
    assert_eq!(safe_depth(Chain::Ethereum), 64);
    assert_eq!(safe_depth(Chain::Tron), 20);
    assert_eq!(safe_depth(Chain::Bitcoin), 6);
}
