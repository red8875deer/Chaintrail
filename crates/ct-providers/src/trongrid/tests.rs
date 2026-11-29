use super::*;
use crate::fixtures::Fixtures;

/// An early (2018-2019) account: TRX in and out, TRX sent to a dice contract, a reverted
/// call, TRC-10 tokens (ignored), staking, USDT and other TRC-20 tokens.
const ACCOUNT: &str = "TWhM1wFtEbqMNXiffbhDFEmzuS7r4tGj2h";
const USDT: &str = "TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t";
/// A TRC-20 token whose list for `ACCOUNT` holds an Approval event between transfers.
const ANTE: &str = "TCN77KWWyUyi2A4Cu7vrh5dnmRyvUuME1E";
/// 10 USDT to `ACCOUNT` (Apr 2019).
const USDT_TX: &str = "1c0004bccd78c4be3b304ef5fd7824f9dea3a6a1340968f2fdbead864fa8e759";
/// 1,898.301 TRX to `ACCOUNT` (Dec 2018), 0.1 TRX bandwidth fee.
const TRX_TX: &str = "78b5e1044c72e378d248dcadffa42556543ed03f18b1c38cbd1f1afddbfc9a3c";
/// A reverted JustSwap call that still paid 0.1141 TRX (Sep 2020).
const FAILED_TX: &str = "fb01a0f0eee8352a12723a80a379b1a3a452ff000768b71d59f96704791b615f";
/// A JustSwap swap paying 62,460.416712 TRX out of the pair contract internally (Sep 2020).
const INTERNAL_TX: &str = "1d7e3bf1c6c2d7a3dd28f53bff1eed2d622e69b012942dc28c32ac439dd88757";

fn tron(a: &str) -> Address {
    Address::parse(Chain::Tron, a).unwrap()
}

fn api(set: &str) -> (TronGrid, Arc<Fixtures>) {
    let f = Arc::new(Fixtures::new("trongrid", set));
    let t = TronGrid::with_transport("api.trongrid.io", "https://api.trongrid.io", f.clone());
    (t, f)
}

async fn all_pages(t: &TronGrid, address: &Address, token: Option<&Address>) -> Vec<HistoryPage> {
    let mut pages = Vec::new();
    let mut cursor = None;
    loop {
        let page = t.history(address, token, cursor.as_deref()).await.unwrap();
        cursor = page.next.clone();
        pages.push(page);
        if cursor.is_none() || pages.len() >= 3 {
            return pages;
        }
    }
}

#[tokio::test]
async fn trx_history_first_pages() {
    let (t, _) = api("trx_history");
    let t = t.with_page_rows(50);
    let me = tron(ACCOUNT);
    let pages = all_pages(&t, &me, None).await;
    let page = &HistoryPage {
        transfers: pages[..2]
            .iter()
            .flat_map(|p| p.transfers.clone())
            .collect(),
        fees: pages[..2].iter().flat_map(|p| p.fees.clone()).collect(),
        next: pages[1].next.clone(),
    };
    // Pages end at block boundaries and continue after the last block.
    let last = page.transfers.iter().map(|t| t.time).max().unwrap();
    assert!(page.next.as_deref().unwrap().starts_with("tg1:a:"));
    let first_of_next = pages[2].transfers.iter().map(|t| t.time).min().unwrap();
    assert!(last < first_of_next);
    let heights: Vec<u64> = page.transfers.iter().map(|t| t.block_height).collect();
    assert!(heights.windows(2).all(|w| w[0] <= w[1]));
    assert!(
        page.transfers
            .iter()
            .all(|t| t.asset.is_native() && t.amount.raw > 0)
    );
    assert!(page.transfers.iter().all(|t| t.from == me || t.to == me));

    // The first movement: 1,898.301 TRX received in block 5251381.
    let first = &page.transfers[0];
    assert_eq!(first.tx_hash, TRX_TX);
    assert_eq!(first.block_height, 5_251_381);
    assert_eq!(first.amount, Amount::new(1_898_301_000, 6));
    assert_eq!(first.to, me);
    assert_eq!(first.kind, TransferKind::Native);
    assert_eq!(first.time, 1_545_806_358);
    // The sender paid that fee, not this account.
    assert!(!page.fees.iter().any(|f| f.tx_hash == TRX_TX));

    // 50 TRX sent to a dice contract as call value.
    let dice = page
        .transfers
        .iter()
        .find(|t| t.tx_hash.starts_with("243d0e385684"))
        .unwrap();
    assert_eq!(dice.from, me);
    assert_eq!(dice.amount.raw, 50_000_000);
    assert_eq!(dice.block_height, 5_251_564);

    // A reverted call moves nothing (its fee was covered by frozen energy: no fee either).
    assert!(
        !page
            .transfers
            .iter()
            .any(|t| t.tx_hash.starts_with("eac129dd1713"))
    );
    // TRC-10 transfers are not TRX.
    assert!(
        !page
            .transfers
            .iter()
            .any(|t| t.tx_hash.starts_with("aa34c6926b55"))
    );
    assert!(page.fees.iter().all(|f| f.payer == me && f.amount > 0));
}

#[tokio::test]
async fn usdt_history_with_block_heights() {
    let (t, _) = api("usdt_history");
    let t = t.with_page_rows(50);
    let me = tron(ACCOUNT);
    let usdt = tron(USDT);
    let pages = all_pages(&t, &me, Some(&usdt)).await;
    assert_eq!(pages.len(), 1);
    let page = &pages[0];
    assert!(page.fees.is_empty());
    let rows: Vec<(u64, String)> = page
        .transfers
        .iter()
        .map(|t| {
            let sign = if t.from == me { "-" } else { "+" };
            (t.block_height, format!("{sign}{}", t.amount))
        })
        .collect();
    // Heights of the last two come from transaction info; Tronscan lists the same blocks
    // (10878950 and 21979962).
    let r = |b, a: &str| (b, a.to_string());
    assert_eq!(
        rows,
        vec![
            r(8_442_197, "+0.00001"),
            r(8_442_244, "-0.000001"),
            r(8_442_309, "-0.000007"),
            r(8_442_424, "+0.00001"),
            r(8_442_674, "-0.00001"),
            r(8_443_048, "+0.000001"),
            r(10_878_950, "-0.000003"),
            r(21_979_962, "+0.000243"),
        ]
    );
    assert_eq!(page.transfers[0].tx_hash, USDT_TX);
    assert!(page.transfers.iter().all(|t| t.asset.symbol == "USDT"
        && t.asset.decimals == 6
        && t.asset.contract.as_ref() == Some(&usdt)
        && t.kind == TransferKind::Token));
}

#[tokio::test]
async fn approval_events_are_not_transfers() {
    let (t, _) = api("ante_history");
    let t = t.with_page_rows(50);
    let me = tron(ACCOUNT);
    let ante = tron(ANTE);
    let page = &all_pages(&t, &me, Some(&ante)).await[0];
    // Eight Transfer events; the Approval among them is skipped.
    assert_eq!(page.transfers.len(), 8);
    assert!(
        !page
            .transfers
            .iter()
            .any(|t| t.tx_hash.starts_with("88dc8e9ec53e"))
    );
}

#[tokio::test]
async fn recent_activity_newest_first() {
    let (t, _) = api("recent");
    let me = tron(ACCOUNT);
    let page = t.recent(&me, None).await.unwrap();
    assert!(page.fees.is_empty());
    let heights: Vec<u64> = page.transfers.iter().map(|t| t.block_height).collect();
    assert!(heights.windows(2).all(|w| w[0] >= w[1]), "{heights:?}");
    assert!(page.transfers.iter().any(|t| t.kind == TransferKind::Token));
    let next = page.next.clone().unwrap();
    assert!(next.starts_with("tg1:d:"));
    let older = t.recent(&me, Some(&next)).await.unwrap();
    assert!(older.transfers[0].block_height < *heights.last().unwrap());
}

#[tokio::test]
async fn trx_transfer() {
    let (t, _) = api("tx_trx");
    let tx = t.tx(TRX_TX).await.unwrap();
    assert!(tx.success);
    assert_eq!(tx.chain, Chain::Tron);
    assert_eq!(tx.to, Some(tron(ACCOUNT)));
    assert_eq!(tx.fee, 100_000);
    assert_eq!(tx.transfers.len(), 1);
    assert_eq!(tx.transfers[0].amount.raw, 1_898_301_000);
    let b = tx.block.unwrap();
    assert_eq!(b.height, 5_251_381);
    assert_eq!(b.time, 1_545_806_358);
    assert_eq!(b.hash.len(), 64);
}

#[tokio::test]
async fn trc20_transfer_from_logs() {
    let (t, _) = api("tx_usdt");
    let tx = t.tx(USDT_TX).await.unwrap();
    assert!(tx.success);
    assert_eq!(tx.fee, 296_310);
    assert_eq!(tx.to, Some(tron(USDT)));
    assert_eq!(tx.method.as_deref(), Some("0xa9059cbb"));
    assert_eq!(tx.transfers.len(), 1);
    let tr = &tx.transfers[0];
    assert_eq!(tr.kind, TransferKind::Token);
    assert_eq!(tr.asset.symbol, "USDT");
    assert_eq!(tr.amount, Amount::new(10, 6));
    assert_eq!(tr.from, tron("TEAxH9kfc28syd1cBrwbsBz88QG5wPL8Ek"));
    assert_eq!(tr.to, tron(ACCOUNT));
    assert_eq!(tr.index, 0);
    assert_eq!(tr.block_height, 8_442_197);
}

#[tokio::test]
async fn failed_transaction_pays_its_fee() {
    let (t, _) = api("tx_failed");
    let tx = t.tx(FAILED_TX).await.unwrap();
    assert!(!tx.success);
    assert_eq!(tx.fee, 114_100);
    assert!(tx.transfers.is_empty());
    assert_eq!(tx.block.unwrap().height, 23_241_533);
}

#[tokio::test]
async fn trx_moved_by_a_contract() {
    let (t, _) = api("tx_internal");
    let tx = t.tx(INTERNAL_TX).await.unwrap();
    assert!(tx.success);
    let internal: Vec<_> = tx
        .transfers
        .iter()
        .filter(|t| t.kind == TransferKind::Internal)
        .collect();
    assert_eq!(internal.len(), 1);
    assert_eq!(internal[0].amount, Amount::new(62_460_416_712, 6));
    assert_eq!(
        internal[0].from,
        Address::tron_from_hex("41a2726afbecbd8e936000ed684cef5e2f5cf43008").unwrap()
    );
    assert_eq!(
        internal[0].to,
        Address::tron_from_hex("41021bef512c6486d4ae482e2cba95843e0e802629").unwrap()
    );
    assert!(tx.transfers.iter().any(|t| t.kind == TransferKind::Token));
}

#[tokio::test]
async fn contract_and_account_summaries() {
    let (t, _) = api("accounts");
    let t = t.with_page_rows(50);
    let usdt = t.account(&tron(USDT)).await.unwrap();
    assert!(usdt.is_contract);
    assert_eq!(usdt.contract_name.as_deref(), Some("TetherToken"));
    let acc = t.account(&tron(ACCOUNT)).await.unwrap();
    assert!(!acc.is_contract);
    assert_eq!(acc.first_seen, Some(1_545_806_355));
    // A lower bound: one newest page.
    assert_eq!(acc.tx_count, 50);
}

#[test]
fn hex_words() {
    assert_eq!(hex_u128(&format!("{:064x}", 10u128)), Some(10));
    assert_eq!(hex_u128(&"0".repeat(64)), Some(0));
    assert_eq!(hex_u128(&format!("{:064x}", u128::MAX)), Some(u128::MAX));
    // A spam token's 256-bit amount.
    assert_eq!(hex_u128(&"f".repeat(64)), None);
}

/// Live check against api.trongrid.io. Run with `cargo test -- --ignored`.
#[tokio::test]
#[ignore = "network"]
async fn live_trongrid() {
    let http = HttpClient::new(crate::public_http_config()).unwrap();
    let t = TronGrid::mainnet(http);
    assert!(t.tip_height().await.unwrap() > 80_000_000);
    let tx = t.tx(USDT_TX).await.unwrap();
    assert_eq!(tx.fee, 296_310);
    let page = t
        .history(&tron(ACCOUNT), Some(&tron(USDT)), None)
        .await
        .unwrap();
    assert_eq!(page.transfers.len(), 8);
    assert!(
        !t.recent(&tron(ACCOUNT), None)
            .await
            .unwrap()
            .transfers
            .is_empty()
    );
}

/// Binance deposit address "Target Property 37" (Hamas donations affidavit, 2025): USDT
/// received from others, so its transaction list gives no TRC-20 heights.
const DEPOSIT: &str = "TKmyTRdBaKXviN5MCJHD7nvfmoSTQ6zzmS";

/// TRC-20 heights from Tronscan's transfer list (one request) equal the heights from one
/// transaction lookup each.
#[tokio::test]
async fn trc20_heights_from_tronscan_match_lookups() {
    let me = tron(DEPOSIT);
    let usdt = tron(USDT);
    let (slow, fs) = api("heights_lookups");
    let by_lookup = all_pages(&slow, &me, Some(&usdt)).await;
    let (fast, ff) = api("heights_tronscan");
    let fast =
        fast.with_tronscan_heights("apilist.tronscanapi.com", "https://apilist.tronscanapi.com");
    let by_tronscan = all_pages(&fast, &me, Some(&usdt)).await;
    let heights = |pages: &[HistoryPage]| -> Vec<(String, u64)> {
        pages
            .iter()
            .flat_map(|p| &p.transfers)
            .map(|t| (t.tx_hash.clone(), t.block_height))
            .collect()
    };
    assert!(heights(&by_lookup).len() >= TRONSCAN_HEIGHTS_MIN);
    assert_eq!(heights(&by_lookup), heights(&by_tronscan));
    assert!(fs.requested("gettransactioninfobyid") >= TRONSCAN_HEIGHTS_MIN);
    assert_eq!(ff.requested("gettransactioninfobyid"), 0);
    assert_eq!(ff.requested("token_trc20/transfers"), 1);
}

/// Target Property 36 (Hamas donations affidavit) holds one TRC-20 token (a look-alike's
/// dust token), with its decimals and symbol from the token list.
#[tokio::test]
async fn token_balances_from_the_account() {
    let (t, f) = api("token_balances");
    let me = tron("TL192dbA29m2pyaug7m7gHCurzGbzFnLEx");
    let b = t.token_balances(&me).await.unwrap();
    assert_eq!(f.requested("/v1/accounts/TL192"), 1);
    assert_eq!(b.len(), 1, "{b:?}");
    assert_eq!(
        b[0].asset.contract,
        Some(tron("THxYWbzAgzQgQaYi9G4mjeL1tq1hdrZe55"))
    );
    assert_eq!(b[0].amount, 138_138);
}
