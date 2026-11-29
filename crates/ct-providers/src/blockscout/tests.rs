use super::*;
use crate::fixtures::Fixtures;

/// A small 2021-2024 account: native in and out, two failed swaps, EIP-1559 transactions,
/// two internal receipts (one from a 1inch swap it made, one from someone else's
/// transaction) and two transactions in one block (20794024).
const EOA: &str = "0x5e903981f9c8fce6c2c48214e3c8056de91c291b";
/// Its 1inch swap: CCV2 tokens in, ETH back through an internal transfer (Sep 2024).
const SWAP: &str = "0x887547b537acbd6406323ee35d9ce953e9c3d8825713d5f8f491a82d85414bbf";
/// Its failed Uniswap V2 swapExactTokensForETH (Aug 2021): pays a fee, moves nothing.
const FAILED: &str = "0x98b742ee9d";
/// An account with USDC transfers (2021-2022).
const USDC_HOLDER: &str = "0x0a847fbabc933a5aeb85f4debb38757a28b3fdf0";
const USDC: &str = "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48";
/// Uniswap V2 router (verified contract).
const ROUTER: &str = "0x7a250d5630b4cf539739df2c5dacb4c659f2488d";
/// An account whose own 2020 transaction Blockscout reports with gasUsed 0.
const GAS_ZERO: &str = "0x57355c391c63dbc86f53ac925452023d7fc1546e";

fn eth(a: &str) -> Address {
    Address::parse(Chain::Ethereum, a).unwrap()
}

fn api(set: &str) -> (Blockscout, Arc<Fixtures>) {
    let f = Arc::new(Fixtures::new("blockscout", set));
    let b = Blockscout::with_transport(
        "eth.blockscout.com",
        "https://eth.blockscout.com",
        f.clone(),
    );
    (b, f)
}

async fn all_pages(b: &Blockscout, address: &Address, token: Option<&Address>) -> Vec<HistoryPage> {
    let mut pages = Vec::new();
    let mut cursor = None;
    loop {
        let page = b.history(address, token, cursor.as_deref()).await.unwrap();
        cursor = page.next.clone();
        pages.push(page);
        if cursor.is_none() {
            return pages;
        }
        assert!(pages.len() < 50, "too many pages");
    }
}

fn wei(s: &str) -> u128 {
    s.parse().unwrap()
}

#[tokio::test]
async fn native_history_in_chain_order_with_fees_and_internal_transfers() {
    let (b, _) = api("native_history");
    let pages = all_pages(&b, &eth(EOA), None).await;
    assert_eq!(pages.len(), 1);
    let page = &pages[0];
    check_native_history(page);
}

/// What the explorer shows for `EOA` (checked by hand on eth.blockscout.com).
fn check_native_history(page: &HistoryPage) {
    let me = eth(EOA);
    // Order: by block, transaction position, then position in the transaction.
    let positions: Vec<_> = page.transfers.iter().map(Transfer::position).collect();
    assert!(positions.windows(2).all(|w| w[0] <= w[1]), "{positions:?}");
    let fee_positions: Vec<_> = page.fees.iter().map(FeePayment::position).collect();
    assert!(fee_positions.windows(2).all(|w| w[0] <= w[1]));

    // First movement: 0.01321021 ETH received in block 11934581, position 57.
    let first = &page.transfers[0];
    assert_eq!(first.block_height, 11_934_581);
    assert_eq!(first.tx_index, 57);
    assert_eq!(first.to, me);
    assert_eq!(first.amount, Amount::new(wei("13210210000000000"), 18));
    assert_eq!(first.kind, TransferKind::Native);
    assert_eq!(first.time, 1_614_365_555);

    // Native in: 8 top-level receipts; out: 4 swaps paid in ETH; internal: 2 receipts.
    let ins = page
        .transfers
        .iter()
        .filter(|t| t.to == me && t.kind == TransferKind::Native)
        .count();
    let outs = page.transfers.iter().filter(|t| t.from == me).count();
    let internal: Vec<_> = page
        .transfers
        .iter()
        .filter(|t| t.kind == TransferKind::Internal)
        .collect();
    assert_eq!((ins, outs, internal.len()), (8, 4, 2));
    assert!(page.transfers.iter().all(|t| t.from == me || t.to == me));
    assert!(
        page.transfers
            .iter()
            .all(|t| t.asset.is_native() && t.amount.raw > 0)
    );

    // The internal receipt of someone else's transaction, with its transaction's position.
    assert_eq!(internal[0].block_height, 13_626_814);
    assert_eq!(internal[0].tx_index, 148);
    assert_eq!(internal[0].index, 15);
    assert_eq!(internal[0].amount.raw, wei("429193265594377"));
    // The ETH back from the 1inch swap: position from the account's own transaction.
    assert_eq!(internal[1].tx_hash, SWAP);
    assert_eq!(internal[1].block_height, 20_794_024);
    assert_eq!(internal[1].tx_index, 215);
    assert_eq!(internal[1].index, 19);
    assert_eq!(internal[1].amount.raw, wei("10639505428341797"));

    // A fee for every transaction the account sent (26 of its 34), failed ones included.
    assert_eq!(page.fees.len(), 26);
    assert!(page.fees.iter().all(|f| f.payer == me));
    let failed = page
        .fees
        .iter()
        .find(|f| f.tx_hash.starts_with(FAILED))
        .unwrap();
    assert_eq!(failed.amount, 23_707 * 38_500_000_000);
    assert!(!page.transfers.iter().any(|t| t.tx_hash.starts_with(FAILED)));
    // EIP-1559: the effective gas price (base fee + tip) as the explorer reports it.
    let swap_fee = page.fees.iter().find(|f| f.tx_hash == SWAP).unwrap();
    assert_eq!(swap_fee.amount, 2_047_482_812_451_478);
    assert_eq!(swap_fee.amount, 170_087 * 12_037_855_994);
    // Two transactions in block 20794024: the approval (position 198) comes first.
    let in_block: Vec<_> = page
        .fees
        .iter()
        .filter(|f| f.block_height == 20_794_024)
        .map(|f| f.tx_index)
        .collect();
    assert_eq!(in_block, vec![198, 215]);
}

#[tokio::test]
async fn small_pages_end_at_block_boundaries_and_add_up() {
    let (b, f) = api("native_history_small_pages");
    let b = b.with_page_rows(10);
    let pages = all_pages(&b, &eth(EOA), None).await;
    assert!(pages.len() >= 4, "{}", pages.len());
    // The newest-first internal list was read once and reused for the following pages.
    assert_eq!(f.requested("/internal-transactions"), 1);
    // Pages do not overlap and never split a block.
    for w in pages.windows(2) {
        let last = w[0]
            .transfers
            .iter()
            .map(|t| t.block_height)
            .chain(w[0].fees.iter().map(|f| f.block_height))
            .max()
            .unwrap();
        let first = w[1]
            .transfers
            .iter()
            .map(|t| t.block_height)
            .chain(w[1].fees.iter().map(|f| f.block_height))
            .min()
            .unwrap();
        assert!(last < first, "{last} >= {first}");
        assert_eq!(
            w[0].next.as_deref(),
            Some(format!("bs1:a:{}", last + 1).as_str())
        );
    }
    let merged = HistoryPage {
        transfers: pages.iter().flat_map(|p| p.transfers.clone()).collect(),
        fees: pages.iter().flat_map(|p| p.fees.clone()).collect(),
        next: None,
    };
    check_native_history(&merged);
}

#[tokio::test]
async fn a_page_never_splits_a_block() {
    let (b, _) = api("native_history_whole_block");
    let b = b.with_page_rows(1);
    let page = b
        .history(&eth(EOA), None, Some("bs1:a:20794024"))
        .await
        .unwrap();
    // Both of the block's transactions and the internal transfer, although a page holds one
    // movement.
    let fees: Vec<_> = page.fees.iter().map(|f| f.tx_index).collect();
    assert_eq!(fees, vec![198, 215]);
    assert_eq!(page.transfers.len(), 1);
    assert_eq!(page.transfers[0].kind, TransferKind::Internal);
    // The page was cut after its block; the next starts at the following block.
    assert_eq!(page.next.as_deref(), Some("bs1:a:20794025"));
}

#[tokio::test]
async fn unindexed_internal_transactions_refuse_the_page() {
    // From block 1,000,000 the range includes 2016-2017 blocks whose internal transactions
    // Blockscout has not fetched (status "2" for the range): the page would be incomplete.
    let (b, _) = api("native_history_unindexed");
    let r = b.history(&eth(EOA), None, Some("bs1:a:1000000")).await;
    assert!(
        matches!(&r, Err(ProviderError::Unavailable { detail, .. }) if detail.contains("not yet indexed")),
        "{r:?}"
    );
}

#[tokio::test]
async fn impossible_gas_used_is_a_bad_response() {
    let (b, _) = api("native_history_gas_zero");
    let r = b.history(&eth(GAS_ZERO), None, None).await;
    assert!(
        matches!(&r, Err(ProviderError::BadResponse { detail, .. }) if detail.contains("gas used 0")),
        "{r:?}"
    );
}

#[tokio::test]
async fn usdc_history() {
    let (b, _) = api("usdc_history");
    let usdc = eth(USDC);
    let pages = all_pages(&b, &eth(USDC_HOLDER), Some(&usdc)).await;
    assert_eq!(pages.len(), 1);
    let page = &pages[0];
    assert!(page.fees.is_empty());
    assert!(page.transfers.iter().all(|t| t.kind == TransferKind::Token
        && t.asset.contract.as_ref() == Some(&usdc)
        && t.asset.symbol == "USDC"
        && t.asset.decimals == 6));
    insta_like(page);
}

/// USDC movements of `USDC_HOLDER`, as the explorer lists them.
fn insta_like(page: &HistoryPage) {
    let me = eth(USDC_HOLDER);
    let rows: Vec<(u64, u32, u32, String)> = page
        .transfers
        .iter()
        .map(|t| {
            let dir = if t.from == me { "-" } else { "+" };
            (
                t.block_height,
                t.tx_index,
                t.index,
                format!("{dir}{}", t.amount),
            )
        })
        .collect();
    // Token history: transaction position 0, block-wide log index (exact order).
    let s = |b, log, d: &str| (b, 0, log, d.to_string());
    assert_eq!(
        rows,
        vec![
            s(12_603_036, 237, "+1000"),
            s(12_661_730, 227, "+4333"),
            s(12_760_982, 310, "-5333"),
            s(13_017_681, 19, "+117"),
            s(13_023_822, 210, "-117"),
            s(13_512_242, 63, "+15.05"),
            s(14_337_842, 303, "-15.05"),
            s(14_790_645, 162, "+3000"),
            s(15_022_457, 234, "-3000"),
        ]
    );
    // 5,333 USDC sent in one transfer (raw 6-decimal units).
    assert_eq!(page.transfers[2].amount.raw, 5_333_000_000);
    assert_eq!(page.transfers[2].time, 1_625_401_313);
}

#[tokio::test]
async fn recent_activity_newest_first_across_assets() {
    let (b, _) = api("recent");
    let me = eth(EOA);
    let mut pages = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let page = b.recent(&me, cursor.as_deref()).await.unwrap();
        assert!(page.fees.is_empty());
        cursor = page.next.clone();
        pages.push(page);
        match &cursor {
            Some(c) => assert!(c.starts_with("bs1:d:"), "{c}"),
            None => break,
        }
        assert!(pages.len() < 20);
    }
    let all: Vec<&Transfer> = pages.iter().flat_map(|p| &p.transfers).collect();
    // Newest first by block and transaction (within a transaction: token, internal, native).
    let order: Vec<_> = all.iter().map(|t| (t.block_height, t.tx_index)).collect();
    assert!(order.windows(2).all(|w| w[0] >= w[1]), "{order:?}");
    // The newest movement: 1 HEX received in block 24860862 (2026).
    let newest = all[0];
    assert_eq!(newest.block_height, 24_860_862);
    assert_eq!(newest.asset.symbol, "HEX");
    assert_eq!(newest.amount, Amount::new(100_000_000, 8));
    assert_eq!(newest.to, me);
    // The 1inch swap's block: CCV2 out and the ETH back (internal), newest first.
    let swap: Vec<_> = all
        .iter()
        .filter(|t| t.block_height == 20_794_024)
        .map(|t| (t.kind, t.asset.symbol.as_str()))
        .collect();
    assert_eq!(
        swap,
        vec![
            (TransferKind::Token, "CCV2"),
            (TransferKind::Internal, "ETH")
        ]
    );
    // Two token transfers of one transaction, newest first: FEG in (later log), DAI out.
    let pair: Vec<_> = all
        .iter()
        .filter(|t| t.block_height == 12_784_419)
        .map(|t| (t.asset.symbol.as_str(), t.tx_index))
        .collect();
    assert_eq!(pair, vec![("FEG", 145), ("DAI", 145)]);
    // Every native movement of the history is there too.
    let native = all.iter().filter(|t| t.asset.is_native()).count();
    assert_eq!(native, 8 + 4 + 2);
    // History cursors are not recent cursors.
    assert!(matches!(
        b.recent(&me, Some("bs1:a:5")).await,
        Err(ProviderError::InvalidInput(_))
    ));
}

#[tokio::test]
async fn swap_transaction() {
    let (b, _) = api("tx_swap");
    let tx = b.tx(SWAP).await.unwrap();
    let me = eth(EOA);
    assert!(tx.success);
    assert_eq!(tx.chain, Chain::Ethereum);
    assert_eq!(tx.from, me);
    assert_eq!(
        tx.to,
        Some(eth("0x1111111254eeb25477b68fb85ed929f73a960582"))
    );
    assert_eq!(tx.tx_index, 215);
    let block = tx.block.as_ref().unwrap();
    assert_eq!(block.height, 20_794_024);
    assert_eq!(
        block.hash,
        "0x5e0cf4168bb770c3ee9190737d51f53819123af46e0271b4d14a3714ebdb1285"
    );
    assert_eq!(block.time, 1_726_862_123); // 2024-09-20 19:55:23 UTC
    assert_eq!(tx.fee, 2_047_482_812_451_478);
    assert_eq!(tx.method.as_deref(), Some("swap"));
    // In: 28.74861561 CCV2 from the account; out: ETH back through an internal transfer.
    let ccv2_out: Vec<_> = tx
        .transfers
        .iter()
        .filter(|t| t.from == me && t.kind == TransferKind::Token)
        .collect();
    assert_eq!(ccv2_out.len(), 1);
    assert_eq!(ccv2_out[0].asset.symbol, "CCV2");
    assert_eq!(
        ccv2_out[0].amount,
        Amount::new(wei("28748615610000000000"), 18)
    );
    assert_eq!(ccv2_out[0].index, 735);
    let eth_back: Vec<_> = tx.transfers.iter().filter(|t| t.to == me).collect();
    assert_eq!(eth_back.len(), 1);
    assert_eq!(eth_back[0].kind, TransferKind::Internal);
    assert_eq!(eth_back[0].amount.raw, wei("10639505428341797"));
    // WETH unwrapped by the router is a burn: a transfer to the zero address.
    let zero = eth("0x0000000000000000000000000000000000000000");
    assert!(tx.transfers.iter().any(|t| t.to == zero
        && t.asset.symbol == "WETH"
        && t.amount.raw == wei("10639505428341797")));
    assert_eq!(
        tx.transfers
            .iter()
            .filter(|t| t.kind == TransferKind::Token)
            .count(),
        6
    );
}

#[tokio::test]
async fn failed_transaction_pays_its_fee_and_moves_nothing() {
    let (b, _) = api("tx_failed");
    let tx = b
        .tx("0x98b742ee9dc2b2842e31d0782a2a0c336009ba245219dae6372d4e28ef9d8d89")
        .await;
    let tx = tx.unwrap();
    assert!(!tx.success);
    assert_eq!(tx.fee, 23_707 * 38_500_000_000);
    assert!(tx.transfers.is_empty());
    assert_eq!(tx.block.unwrap().height, 13_000_033);
}

#[tokio::test]
async fn contract_and_account_summaries() {
    let (b, _) = api("accounts");
    let router = b.account(&eth(ROUTER)).await.unwrap();
    assert!(router.is_contract);
    assert_eq!(router.contract_name.as_deref(), Some("UniswapV2Router02"));
    // Blockscout's counters are far too low (29 or 61 transactions in Nov 2026; the tab
    // counter says "more than 50"): a lower bound.
    assert!(router.tx_count >= 51, "{}", router.tx_count);

    let eoa = b.account(&eth(EOA)).await.unwrap();
    assert!(!eoa.is_contract);
    assert_eq!(eoa.contract_name, None);
    assert_eq!(eoa.tx_count, 34);
}

#[test]
fn rate_limit_answers_are_not_empty_pages() {
    let env: Envelope =
        serde_json::from_str(r#"{"message":"Too many requests","result":null}"#).unwrap();
    assert!(env.is_rate_limited());
    let env: Envelope =
        serde_json::from_str(r#"{"status":"0","message":"No transactions found","result":[]}"#)
            .unwrap();
    assert!(!env.is_rate_limited());
}

#[test]
fn utc_timestamps() {
    assert_eq!(
        parse_utc("2024-09-20T19:55:23.000000Z"),
        Some(1_726_862_123)
    );
    assert_eq!(parse_utc("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(parse_utc("2024-02-29T00:00:00.000Z"), Some(1_709_164_800));
    assert_eq!(parse_utc("garbage"), None);
}

/// Live check against eth.blockscout.com. Run with `cargo test -- --ignored`.
#[tokio::test]
#[ignore = "network"]
async fn live_blockscout() {
    // The app's settings: Blockscout needs its longer timeout for some first answers.
    let http = HttpClient::new(crate::public_http_config()).unwrap();
    let b = Blockscout::eth(http);
    assert!(b.tip_height().await.unwrap() > 26_000_000);
    let tx = b.tx(SWAP).await.unwrap();
    assert_eq!(tx.fee, 2_047_482_812_451_478);
    let page = b.history(&eth(EOA), None, None).await.unwrap();
    check_native_history(&page);
    let recent = b.recent(&eth(EOA), None).await.unwrap();
    assert!(!recent.transfers.is_empty());
}

/// The USDT contract's owner (Tether): the official USDT and look-alike tokens also called
/// USDT, among other ERC-20 balances; NFTs left out.
#[tokio::test]
async fn token_balances_are_erc20_with_look_alikes_kept() {
    let (b, f) = api("token_balances");
    let a = Address::parse(
        Chain::Ethereum,
        "0xc6cde7c39eb2f0f0095f41570af89efc2c1ea828",
    )
    .unwrap();
    let t = b.token_balances(&a).await.unwrap();
    assert_eq!(f.requested("/token-balances"), 1);
    assert!(t.len() >= 20, "{t:?}");
    assert!(t.iter().all(|x| x.amount > 0 && x.asset.contract.is_some()));
    let usdt = Address::parse(
        Chain::Ethereum,
        "0xdac17f958d2ee523a2206206994597c13d831ec7",
    )
    .unwrap();
    let official: Vec<_> = t
        .iter()
        .filter(|x| x.asset.contract.as_ref() == Some(&usdt))
        .collect();
    assert_eq!(official.len(), 1);
    assert_eq!(official[0].asset.decimals, 6);
    // Look-alikes: same symbol, other contracts (the UI flags them).
    let look_alikes = t
        .iter()
        .filter(|x| x.asset.symbol == "USDT" && x.asset.contract.as_ref() != Some(&usdt))
        .count();
    assert!(look_alikes >= 1, "{t:?}");
}
