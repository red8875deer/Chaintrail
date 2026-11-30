//! Account-chain trace engine (ADR-0012) on in-memory data.

use ct_core::{Claim, Confidence, EntityCategory, Label};
use ct_trace::account::testing::{MemoryAccount, atx, eth, ether, hash, token};
use ct_trace::account::{
    AccountFlowRole, AccountSeed, AccountTraceConfig, AccountTraceReport, AllocationRule,
    trace_account,
};
use ct_trace::{Direction, LeadKind, MemoryLabels, NoLabels, StopReason};

const ETH: u128 = 1_000_000_000_000_000_000;

fn tok() -> ct_core::Asset {
    token(500)
}

async fn run_with(
    p: &MemoryAccount,
    labels: &dyn ct_trace::LabelLookup,
    seed: AccountSeed,
    config: AccountTraceConfig,
) -> AccountTraceReport {
    let r = trace_account(p, labels, seed, config, &mut |_| {})
        .await
        .expect("trace runs");
    if r.config.rule.conserves() {
        assert_eq!(
            r.accounted(),
            r.seed_amount + r.stats.over_allocated,
            "accounting: {r:#?}"
        );
    }
    r
}

async fn run(
    p: &MemoryAccount,
    seed: AccountSeed,
    config: AccountTraceConfig,
) -> AccountTraceReport {
    run_with(p, &NoLabels, seed, config).await
}

fn fwd() -> AccountTraceConfig {
    AccountTraceConfig {
        min_amount: Some(1),
        ..Default::default()
    }
}

fn back() -> AccountTraceConfig {
    AccountTraceConfig {
        direction: Direction::Backward,
        min_amount: Some(1),
        ..Default::default()
    }
}

/// The victim (1) pays the scammer (2) 100 tokens in tx 1.
fn victim_pays() -> ct_core::AccountTx {
    atx(
        1,
        100,
        0,
        &eth(1),
        0,
        &[(eth(1), eth(2), tok(), 100_000_000)],
    )
}

fn seed_to(n: u16, tx: u32) -> AccountSeed {
    AccountSeed {
        tx_hash: hash(tx),
        to: eth(n),
        token: Some(eth(500)),
    }
}

fn label(n: u16, entity: &str, category: EntityCategory) -> Label {
    Label {
        address: eth(n),
        entity: entity.into(),
        category,
        claim: Claim::Attribution {
            source: "test-pack".into(),
            confidence: Confidence::High,
            as_of: None,
            url: None,
        },
        note: None,
    }
}

#[tokio::test]
async fn funds_moved_whole_are_facts_to_where_they_rest() {
    let p = MemoryAccount::new([
        victim_pays(),
        atx(
            2,
            101,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(3), tok(), 100_000_000)],
        ),
    ]);
    let r = run(&p, seed_to(2, 1), fwd()).await;
    assert_eq!(r.seed_amount, 100_000_000);
    assert_eq!(r.leads.len(), 1);
    let l = &r.leads[0];
    assert_eq!(l.kind, LeadKind::AtRest);
    assert_eq!(l.address, Some(eth(3)));
    assert_eq!(l.amount, 100_000_000);
    assert_eq!(l.claim, Claim::Fact);
    assert_eq!(l.mixed_in, None);
    assert_eq!(l.hops, 1);
    assert_eq!(l.path, vec![hash(1), hash(2)]);
    assert_eq!(r.flows.len(), 1);
}

/// Token transfer lists do not say where a transaction sits in its block: the seed from the
/// transaction lookup (tx_index 7) is the same transfer as the history's (tx_index 0), not an
/// extra untraced inflow (it was counted twice once on real Blockscout data).
#[tokio::test]
async fn histories_without_tx_positions_still_match_the_seed() {
    let txs = [
        atx(
            1,
            100,
            7,
            &eth(1),
            0,
            &[(eth(1), eth(2), tok(), 100_000_000)],
        ),
        atx(
            2,
            101,
            3,
            &eth(2),
            0,
            &[(eth(2), eth(3), tok(), 100_000_000)],
        ),
    ];
    let p = MemoryAccount::new(txs.clone()).without_history_tx_index();
    let r = run(&p, seed_to(2, 1), fwd()).await;
    assert_eq!(r.leads.len(), 1, "{:#?}", r.leads);
    assert_eq!(r.leads[0].address, Some(eth(3)));
    assert_eq!(r.leads[0].amount, 100_000_000);
    assert_eq!(r.leads[0].claim, Claim::Fact);
    // Backward from the second transfer: the 100 came from 1, all of it.
    let p = MemoryAccount::new(txs).without_history_tx_index();
    let r = run(&p, seed_to(3, 2), back()).await;
    let from_1: u128 = r
        .flows
        .iter()
        .filter(|f| f.from == eth(1))
        .map(|f| f.seed_equivalent)
        .sum();
    assert_eq!(from_1, 100_000_000, "{:#?}", r.flows);
}

/// Tron sources do not order transactions within a block: an outflow listed before the
/// inflow that funded it (same block) must not look like a credit the history lacks.
#[tokio::test]
async fn tron_blocks_take_inflows_before_outflows() {
    // Block 101: tx 3 (sorts first by hash) pays 150 out; tx 4 brings the 50 it needed.
    let txs = [
        victim_pays(),
        atx(
            3,
            101,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(3), tok(), 150_000_000)],
        ),
        atx(
            4,
            101,
            0,
            &eth(9),
            0,
            &[(eth(9), eth(2), tok(), 50_000_000)],
        ),
    ];
    let tron = MemoryAccount::new(txs.clone())
        .without_history_tx_index()
        .with_chain(ct_core::Chain::Tron);
    let r = run(&tron, seed_to(2, 1), fwd()).await;
    assert_eq!(r.stats.shortfalls, 0, "{:#?}", r.leads);
    let l = r.leads.iter().find(|l| l.address == Some(eth(3))).unwrap();
    assert_eq!(l.seed_equivalent, 100_000_000);
}

/// The same, when the inflow is not the first transfer of its transaction: the replay must
/// keep the block's order (inflows first), not re-sort by each transfer's place in its own
/// transaction (which put the outflow, index 0, before the inflow, index 1).
#[tokio::test]
async fn tron_blocks_keep_inflows_first_whatever_their_index() {
    let txs = [
        victim_pays(),
        atx(
            3,
            101,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(3), tok(), 150_000_000)],
        ),
        atx(
            4,
            101,
            0,
            &eth(9),
            0,
            &[
                (eth(9), eth(8), tok(), 1_000_000),
                (eth(9), eth(2), tok(), 50_000_000),
            ],
        ),
    ];
    let tron = MemoryAccount::new(txs)
        .without_history_tx_index()
        .with_chain(ct_core::Chain::Tron);
    let r = run(&tron, seed_to(2, 1), fwd()).await;
    assert_eq!(r.stats.shortfalls, 0, "{:#?}", r.leads);
    let l = r.leads.iter().find(|l| l.address == Some(eth(3))).unwrap();
    assert_eq!(l.seed_equivalent, 100_000_000, "{:#?}", r.leads);
}

/// Address 2 already holds 100 untraced tokens, receives the 100 traced, then pays 50 to 4
/// and 150 to 5.
fn mixed_wallet() -> MemoryAccount {
    MemoryAccount::new([
        atx(
            9,
            90,
            0,
            &eth(9),
            0,
            &[(eth(9), eth(2), tok(), 100_000_000)],
        ),
        victim_pays(),
        atx(
            2,
            101,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(4), tok(), 50_000_000)],
        ),
        atx(
            3,
            102,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(5), tok(), 150_000_000)],
        ),
    ])
}

fn at(r: &AccountTraceReport, n: u16) -> u128 {
    r.leads
        .iter()
        .filter(|l| l.address == Some(eth(n)))
        .map(|l| l.amount)
        .sum()
}

#[tokio::test]
async fn mixed_wallets_follow_the_allocation_rule() {
    let p = mixed_wallet();
    let pr = run(&p, seed_to(2, 1), fwd()).await;
    assert_eq!((at(&pr, 4), at(&pr, 5)), (25_000_000, 75_000_000));
    // Allocations, not facts: the wallet held other funds.
    for l in &pr.leads {
        assert!(l.mixed_in.is_some(), "{l:?}");
        assert_eq!(l.confidence, Confidence::Medium);
    }
    let rule = |rule| AccountTraceConfig { rule, ..fwd() };
    let fifo = run(&p, seed_to(2, 1), rule(AllocationRule::Fifo)).await;
    assert_eq!((at(&fifo, 4), at(&fifo, 5)), (0, 100_000_000));
    let lifo = run(&p, seed_to(2, 1), rule(AllocationRule::Lifo)).await;
    assert_eq!((at(&lifo, 4), at(&lifo, 5)), (50_000_000, 50_000_000));
    let libr = run(&p, seed_to(2, 1), rule(AllocationRule::Libr)).await;
    assert_eq!((at(&libr, 4), at(&libr, 5)), (0, 100_000_000));
    let poison = run(&p, seed_to(2, 1), rule(AllocationRule::Poison)).await;
    assert_eq!((at(&poison, 4), at(&poison, 5)), (50_000_000, 150_000_000));
    // An upper bound: the amounts add up to more than was traced (their seed equivalents
    // still add up to the seed).
    assert!(poison.leads.iter().map(|l| l.amount).sum::<u128>() > poison.seed_amount);
    assert_eq!(pr.allocation, "pro-rata");
}

#[tokio::test]
async fn fees_paid_from_traced_ether_are_counted() {
    // 2 receives 1 ETH, pays 0.9 ETH to 3 with a 0.01 ETH fee: 0.09 ETH stays.
    let p = MemoryAccount::new([
        atx(1, 100, 0, &eth(1), 0, &[(eth(1), eth(2), ether(), ETH)]),
        atx(
            2,
            101,
            0,
            &eth(2),
            ETH / 100,
            &[(eth(2), eth(3), ether(), ETH * 9 / 10)],
        ),
    ]);
    let seed = AccountSeed {
        tx_hash: hash(1),
        to: eth(2),
        token: None,
    };
    let r = run(&p, seed, fwd()).await;
    assert_eq!(r.stats.fees, ETH / 100);
    assert_eq!(at(&r, 3), ETH * 9 / 10);
    assert_eq!(at(&r, 2), ETH * 9 / 100);
    // Wei amounts are written as strings.
    let json = serde_json::to_string(&r).unwrap();
    assert!(
        json.contains(&format!("\"seed_amount\":\"{ETH}\"")),
        "{json}"
    );
}

#[tokio::test]
async fn labelled_exchange_is_an_endpoint() {
    let p = MemoryAccount::new([
        victim_pays(),
        atx(
            2,
            101,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(3), tok(), 100_000_000)],
        ),
    ]);
    let labels = MemoryLabels::new([label(3, "Example Exchange", EntityCategory::Exchange)]);
    let r = run_with(&p, &labels, seed_to(2, 1), fwd()).await;
    let l = &r.leads[0];
    assert_eq!(l.kind, LeadKind::Endpoint);
    assert_eq!(l.category, Some(EntityCategory::Exchange));
    assert_eq!(l.title, "Example Exchange (exchange)");
    // The exchange's history was never read.
    assert_eq!(r.stats.histories, 1);
}

#[tokio::test]
async fn deposit_address_sweeping_to_a_busy_wallet_is_a_service() {
    // 3 receives the funds (and another customer's) and sweeps everything to hot wallet 4.
    let p = MemoryAccount::new([
        victim_pays(),
        atx(
            2,
            101,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(3), tok(), 100_000_000)],
        ),
        atx(
            3,
            102,
            0,
            &eth(3),
            0,
            &[(eth(3), eth(4), tok(), 100_000_000)],
        ),
    ])
    .with_activity(&eth(4), 50_000, 80_000);
    let r = run(&p, seed_to(2, 1), fwd()).await;
    let l = &r.leads[0];
    assert_eq!(l.kind, LeadKind::Endpoint);
    assert_eq!(l.address, Some(eth(3)));
    assert_eq!(l.title, "Likely service: deposit address");
    let Claim::Inference { heuristic, .. } = &l.claim else {
        panic!("{l:?}")
    };
    assert_eq!(heuristic, "account.deposit_address");
    // Named after the collecting wallet's label.
    let labels = MemoryLabels::new([label(4, "Example Exchange", EntityCategory::Exchange)]);
    let r = run_with(&p, &labels, seed_to(2, 1), fwd()).await;
    assert_eq!(
        r.leads[0].title,
        "Likely Example Exchange (exchange): deposit address"
    );
}

#[tokio::test]
async fn gas_funding_by_the_collecting_wallet_strengthens_a_deposit() {
    // The hot wallet 4 sends deposit address 3 a little ETH for fees before the sweep.
    let p = MemoryAccount::new([
        victim_pays(),
        atx(
            5,
            100,
            1,
            &eth(4),
            0,
            &[(eth(4), eth(3), ether(), ETH / 1_000)],
        ),
        atx(
            2,
            101,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(3), tok(), 100_000_000)],
        ),
        atx(
            3,
            102,
            0,
            &eth(3),
            21_000,
            &[(eth(3), eth(4), tok(), 100_000_000)],
        ),
    ])
    .with_activity(&eth(4), 50_000, 80_000);
    let r = run(&p, seed_to(2, 1), fwd()).await;
    let l = &r.leads[0];
    assert_eq!(l.title, "Likely service: deposit address");
    assert_eq!(l.confidence, Confidence::High);
    let Claim::Inference { evidence, .. } = &l.claim else {
        panic!("{l:?}")
    };
    assert!(
        evidence.iter().any(|e| e.contains("(for fees) came from")),
        "{evidence:?}"
    );
}

#[tokio::test]
async fn contracts_and_busy_wallets_end_the_trace() {
    let p = MemoryAccount::new([
        victim_pays(),
        atx(
            2,
            101,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(7), tok(), 60_000_000)],
        ),
        atx(
            3,
            102,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(8), tok(), 40_000_000)],
        ),
    ])
    .with_contract(&eth(7), Some("VaultV2"))
    .with_activity(&eth(8), 2_000, 0);
    let r = run(&p, seed_to(2, 1), fwd()).await;
    let c = r.leads.iter().find(|l| l.address == Some(eth(7))).unwrap();
    assert_eq!(c.title, "Sent to a contract: VaultV2 (not identified)");
    let b = r.leads.iter().find(|l| l.address == Some(eth(8))).unwrap();
    assert_eq!(b.title, "Likely service (busy wallet)");
    assert_eq!(b.confidence, Confidence::Medium);
}

#[tokio::test]
async fn swaps_continue_in_the_asset_received() {
    // 2 swaps its 100 tokens for 0.5 ETH at router 7 (paid back by an internal transfer in
    // the same transaction), then sends the ETH to 6.
    let p = MemoryAccount::new([
        victim_pays(),
        atx(
            2,
            101,
            0,
            &eth(2),
            0,
            &[
                (eth(2), eth(7), tok(), 100_000_000),
                (eth(7), eth(2), ether(), ETH / 2),
            ],
        ),
        atx(3, 102, 0, &eth(2), 0, &[(eth(2), eth(6), ether(), ETH / 2)]),
    ])
    .with_contract(&eth(7), Some("SwapRouter"));
    let r = run(&p, seed_to(2, 1), fwd()).await;
    assert_eq!(r.stats.swaps, 1);
    let l = r.leads.iter().find(|l| l.address == Some(eth(6))).unwrap();
    assert_eq!(l.asset.symbol, "ETH");
    assert_eq!(l.amount, ETH / 2);
    // It stands for the whole seed; amounts after a swap are allocations.
    assert_eq!(l.seed_equivalent, 100_000_000);
    assert!(l.mixed_in.is_some());
    assert!(r.flows.iter().any(|f| f.role == AccountFlowRole::Swap));
    // Both sides of the swap name the contract, structurally (not only in the note).
    let swaps: Vec<_> = r.flows.iter().filter_map(|f| f.swap.as_ref()).collect();
    assert_eq!(swaps.len(), 2, "{:#?}", r.flows);
    assert!(swaps.iter().all(|s| s.contract == eth(7)));
    // The router itself is not a lead.
    assert!(r.leads.iter().all(|l| l.address != Some(eth(7))));
}

#[tokio::test]
async fn funds_reaching_an_address_twice_are_counted_once_each() {
    // 2 sends 60 to 3 directly and 40 via 4; 3 sends everything to 5 later.
    let p = MemoryAccount::new([
        victim_pays(),
        atx(
            2,
            101,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(3), tok(), 60_000_000)],
        ),
        atx(
            3,
            102,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(4), tok(), 40_000_000)],
        ),
        atx(
            4,
            103,
            0,
            &eth(4),
            0,
            &[(eth(4), eth(3), tok(), 40_000_000)],
        ),
        atx(
            5,
            104,
            0,
            &eth(3),
            0,
            &[(eth(3), eth(5), tok(), 100_000_000)],
        ),
    ]);
    let r = run(&p, seed_to(2, 1), fwd()).await;
    assert_eq!(at(&r, 5), 100_000_000);
    assert_eq!(r.leads.len(), 1, "{:#?}", r.leads);
}

#[tokio::test]
async fn cycles_end_and_balance() {
    // 2 → 3 → 2 → 3 … back and forth with a little kept each time.
    let mut txs = vec![victim_pays()];
    let mut amount = 100_000_000u128;
    for k in 0..6u32 {
        let (a, b) = if k % 2 == 0 { (2, 3) } else { (3, 2) };
        amount -= 1_000_000;
        txs.push(atx(
            10 + k,
            101 + k as u64,
            0,
            &eth(a),
            0,
            &[(eth(a), eth(b), tok(), amount)],
        ));
    }
    let p = MemoryAccount::new(txs);
    let r = run(&p, seed_to(2, 1), fwd()).await;
    assert!(
        r.leads.iter().all(|l| l.kind == LeadKind::AtRest),
        "{:#?}",
        r.leads
    );
}

#[tokio::test]
async fn hop_limit_and_budget_stop_branches() {
    let mut txs = vec![victim_pays()];
    for k in 0..5u16 {
        txs.push(atx(
            10 + k as u32,
            101 + k as u64,
            0,
            &eth(2 + k),
            0,
            &[(eth(2 + k), eth(3 + k), tok(), 100_000_000)],
        ));
    }
    let p = MemoryAccount::new(txs);
    let r = run(
        &p,
        seed_to(2, 1),
        AccountTraceConfig {
            max_hops: 2,
            ..fwd()
        },
    )
    .await;
    let l = &r.leads[0];
    assert_eq!(
        l.kind,
        LeadKind::Unexplored {
            stop: StopReason::HopLimit
        }
    );
    assert_eq!(l.hops, 2);
    let r = run(
        &p,
        seed_to(2, 1),
        AccountTraceConfig {
            max_addresses: 2,
            ..fwd()
        },
    )
    .await;
    assert!(r.stats.budget_exhausted);
    assert!(matches!(
        r.leads[0].kind,
        LeadKind::Unexplored {
            stop: StopReason::Budget
        }
    ));
}

#[tokio::test]
async fn long_histories_are_busy_wallets() {
    let mut txs = vec![victim_pays()];
    for k in 0..30u32 {
        txs.push(atx(
            100 + k,
            50 + k as u64,
            0,
            &eth(20),
            0,
            &[(eth(20), eth(3), tok(), 1_000)],
        ));
    }
    txs.push(atx(
        2,
        101,
        0,
        &eth(2),
        0,
        &[(eth(2), eth(3), tok(), 100_000_000)],
    ));
    let p = MemoryAccount::new(txs).with_page(10);
    let r = run(
        &p,
        seed_to(2, 1),
        AccountTraceConfig {
            max_history: 20,
            ..fwd()
        },
    )
    .await;
    let l = r.leads.iter().find(|l| l.address == Some(eth(3))).unwrap();
    assert_eq!(l.title, "Likely service (busy wallet)");
}

#[tokio::test]
async fn data_errors_are_reported() {
    let p = MemoryAccount::new([
        victim_pays(),
        atx(
            2,
            101,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(3), tok(), 100_000_000)],
        ),
    ])
    .with_failing(&eth(3));
    let r = run(&p, seed_to(2, 1), fwd()).await;
    assert!(matches!(
        &r.leads[0].kind,
        LeadKind::Unexplored {
            stop: StopReason::Error(_)
        }
    ));
}

#[tokio::test]
async fn backward_finds_the_sources_in_proportion() {
    // 1 received 100 from A (30) and 300 from B (31), then paid 200 to 2 (the seed).
    let p = MemoryAccount::new([
        atx(
            30,
            90,
            0,
            &eth(30),
            0,
            &[(eth(30), eth(1), tok(), 100_000_000)],
        ),
        atx(
            31,
            91,
            0,
            &eth(31),
            0,
            &[(eth(31), eth(1), tok(), 300_000_000)],
        ),
        atx(
            1,
            100,
            0,
            &eth(1),
            0,
            &[(eth(1), eth(2), tok(), 200_000_000)],
        ),
    ])
    .with_activity(&eth(30), 5_000, 5_000);
    let labels = MemoryLabels::new([label(31, "Example Exchange", EntityCategory::Exchange)]);
    let r = run_with(&p, &labels, seed_to(2, 1), back()).await;
    assert_eq!(r.seed_amount, 200_000_000);
    let a = r.leads.iter().find(|l| l.address == Some(eth(30))).unwrap();
    let b = r.leads.iter().find(|l| l.address == Some(eth(31))).unwrap();
    assert_eq!((a.amount, b.amount), (50_000_000, 150_000_000));
    assert_eq!(b.title, "Example Exchange (exchange)");
    assert_eq!(a.title, "Likely service (busy wallet)");
    assert!(r.flows.iter().all(|f| f.role == AccountFlowRole::Source));
}

#[tokio::test]
async fn backward_ends_at_newly_issued_tokens() {
    let zero = ct_core::Address::parse(
        ct_core::Chain::Ethereum,
        "0x0000000000000000000000000000000000000000",
    )
    .unwrap();
    let p = MemoryAccount::new([
        atx(
            30,
            90,
            0,
            &zero,
            0,
            &[(zero.clone(), eth(1), tok(), 100_000_000)],
        ),
        atx(
            1,
            100,
            0,
            &eth(1),
            0,
            &[(eth(1), eth(2), tok(), 100_000_000)],
        ),
    ]);
    let r = run(&p, seed_to(2, 1), back()).await;
    let l = &r.leads[0];
    assert_eq!(l.kind, LeadKind::Mined);
    assert_eq!(l.title, "Newly issued TOK");
    assert_eq!(l.amount, 100_000_000);
}

/// A label on the zero address (one GraphSense pack had one) must not hide mints, and funds
/// sent there forward are destroyed, not "at a busy wallet".
#[tokio::test]
async fn the_zero_address_is_mint_and_burn_whatever_its_label() {
    let zero = ct_core::Address::parse(
        ct_core::Chain::Ethereum,
        "0x0000000000000000000000000000000000000000",
    )
    .unwrap();
    let txs = [
        atx(
            30,
            90,
            0,
            &zero,
            0,
            &[(zero.clone(), eth(1), tok(), 100_000_000)],
        ),
        atx(
            1,
            100,
            0,
            &eth(1),
            0,
            &[(eth(1), eth(2), tok(), 100_000_000)],
        ),
        atx(
            2,
            101,
            0,
            &eth(2),
            0,
            &[(eth(2), zero.clone(), tok(), 100_000_000)],
        ),
    ];
    let mut zero_label = label(0, "maker_FAUCET", EntityCategory::Defi);
    zero_label.address = zero.clone();
    let labels = MemoryLabels::new([zero_label]);
    let p = MemoryAccount::new(txs.clone()).with_activity(&zero, 1_000_000, 1_000_000);
    let r = run_with(&p, &labels, seed_to(2, 1), back()).await;
    assert_eq!(r.leads[0].kind, LeadKind::Mined, "{:#?}", r.leads);
    assert_eq!(r.leads[0].title, "Newly issued TOK");
    let r = run_with(&p, &labels, seed_to(2, 1), fwd()).await;
    let l = &r.leads[0];
    assert_eq!(l.kind, LeadKind::Burned, "{:#?}", r.leads);
    assert_eq!(l.address, Some(zero));
    assert_eq!(l.claim, Claim::Fact);
    assert_eq!(l.amount, 100_000_000);
}

/// A wallet whose only payment swaps everything at a labelled DEX pool is swapping, not a
/// deposit address of the DEX: the swap is decoded and the funds go on in the asset received.
#[tokio::test]
async fn paying_only_a_dex_is_a_swap_not_a_deposit() {
    // 2 (the seed, exempt from the deposit check) pays 3, which swaps it all at the pool.
    let pool = eth(40);
    let p = MemoryAccount::new([
        victim_pays(),
        atx(
            2,
            101,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(3), tok(), 100_000_000)],
        ),
        atx(
            3,
            102,
            0,
            &eth(3),
            0,
            &[
                (eth(3), pool.clone(), tok(), 100_000_000),
                (pool.clone(), eth(3), ether(), 3 * ETH),
            ],
        ),
        atx(4, 103, 0, &eth(3), 0, &[(eth(3), eth(5), ether(), 3 * ETH)]),
    ])
    .with_contract(&pool, Some("UniswapV2Pair"))
    .with_activity(&pool, 50_000, 50_000);
    let labels = MemoryLabels::new([label(40, "Uniswap", EntityCategory::Dex)]);
    let r = run_with(&p, &labels, seed_to(2, 1), fwd()).await;
    assert!(
        r.leads.iter().all(|l| !l.title.contains("deposit address")),
        "{:#?}",
        r.leads
    );
    assert_eq!(r.stats.swaps, 1, "{:#?}", r.leads);
    let l = r.leads.iter().find(|l| l.address == Some(eth(5))).unwrap();
    assert_eq!(l.asset, ether());
    assert_eq!(l.seed_equivalent, 100_000_000);
}

#[tokio::test]
async fn backward_goes_through_swaps() {
    // 1 swapped 2 ETH for 100 tokens at router 7, then paid the tokens to 2 (the seed);
    // the ETH came from 40.
    let p = MemoryAccount::new([
        atx(
            40,
            90,
            0,
            &eth(40),
            0,
            &[(eth(40), eth(1), ether(), 2 * ETH)],
        ),
        atx(
            41,
            95,
            0,
            &eth(1),
            0,
            &[
                (eth(1), eth(7), ether(), 2 * ETH),
                (eth(7), eth(1), tok(), 100_000_000),
            ],
        ),
        atx(
            1,
            100,
            0,
            &eth(1),
            0,
            &[(eth(1), eth(2), tok(), 100_000_000)],
        ),
    ])
    .with_contract(&eth(7), Some("SwapRouter"));
    let r = run(&p, seed_to(2, 1), back()).await;
    assert_eq!(r.stats.swaps, 1);
    let l = r.leads.iter().find(|l| l.address == Some(eth(40))).unwrap();
    assert_eq!(l.asset.symbol, "ETH");
    assert_eq!(l.amount, 2 * ETH);
    assert_eq!(l.seed_equivalent, 100_000_000);
    let s = r.flows.iter().find_map(|f| f.swap.as_ref()).unwrap();
    assert_eq!(s.contract, eth(7));
    // The graph starts at the seed's sender, not at the swap contract.
    let g = ct_trace::account::graph::build(&r);
    let start: Vec<_> = g.nodes.iter().filter(|n| n.seed).collect();
    assert_eq!(start.len(), 1);
    assert_eq!(start[0].address, eth(1).to_string());
}

/// Re-run as of a block: movements in later blocks are left out of the history, so the funds
/// are still held where they were.
#[tokio::test]
async fn as_of_a_block_later_movements_are_ignored() {
    let p = MemoryAccount::new([
        victim_pays(),
        atx(
            2,
            105,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(3), tok(), 100_000_000)],
        ),
    ]);
    let as_of = |h| AccountTraceConfig {
        as_of_height: Some(h),
        ..fwd()
    };
    let r = run(&p, seed_to(2, 1), as_of(104)).await;
    assert_eq!(r.leads.len(), 1, "{:#?}", r.leads);
    let l = &r.leads[0];
    assert_eq!(
        (l.kind.clone(), l.address.clone()),
        (LeadKind::AtRest, Some(eth(2)))
    );
    assert_eq!(l.amount, 100_000_000);
    assert_eq!(l.claim, Claim::Fact);
    assert_eq!(l.title, "Funds at rest (still held as of block 104)");

    let r = run(&p, seed_to(2, 1), as_of(105)).await;
    assert_eq!(r.leads[0].address, Some(eth(3)), "{:#?}", r.leads);

    let e = trace_account(&p, &NoLabels, seed_to(2, 1), as_of(99), &mut |_| {})
        .await
        .unwrap_err();
    assert!(e.to_string().contains("after block 99"), "{e}");
}

/// A Safe multisig is a contract that holds its owners' funds like a plain address: funds
/// are followed through it, while another contract ends the trace.
#[tokio::test]
async fn smart_contract_wallets_are_followed_through() {
    let txs = [
        victim_pays(),
        atx(
            2,
            101,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(3), tok(), 100_000_000)],
        ),
        atx(
            3,
            102,
            0,
            &eth(7),
            0,
            &[(eth(3), eth(4), tok(), 100_000_000)],
        ),
    ];
    let safe = MemoryAccount::new(txs.clone()).with_contract(&eth(3), Some("GnosisSafeProxy"));
    let r = run(&safe, seed_to(2, 1), fwd()).await;
    assert_eq!(r.leads.len(), 1, "{:#?}", r.leads);
    assert_eq!(r.leads[0].address, Some(eth(4)));
    assert_eq!(r.leads[0].kind, LeadKind::AtRest);
    assert_eq!(r.leads[0].claim, Claim::Fact);

    let pool = MemoryAccount::new(txs).with_contract(&eth(3), Some("UniswapV2Pair"));
    let r = run(&pool, seed_to(2, 1), fwd()).await;
    assert_eq!(r.leads.len(), 1, "{:#?}", r.leads);
    assert_eq!(r.leads[0].address, Some(eth(3)));
    assert_eq!(r.leads[0].kind, LeadKind::Endpoint);
}

#[tokio::test]
async fn bad_seeds_are_refused() {
    let p = MemoryAccount::new([victim_pays()]);
    let e = trace_account(&p, &NoLabels, seed_to(3, 1), fwd(), &mut |_| {}).await;
    assert!(e.is_err());
    let e = trace_account(
        &p,
        &NoLabels,
        seed_to(2, 1),
        AccountTraceConfig {
            seed_share: Some(200_000_000),
            ..fwd()
        },
        &mut |_| {},
    )
    .await;
    assert!(e.is_err());
    // A share of 0 is refused, never read as "the whole transfer".
    let e = trace_account(
        &p,
        &NoLabels,
        seed_to(2, 1),
        AccountTraceConfig {
            seed_share: Some(0),
            ..fwd()
        },
        &mut |_| {},
    )
    .await
    .unwrap_err();
    assert!(e.to_string().contains("nothing to trace"), "{e}");
}

/// Small deterministic pseudo-random generator (no extra dependency).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[tokio::test]
async fn random_graphs_always_balance() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let rules = [
        AllocationRule::ProRata,
        AllocationRule::Fifo,
        AllocationRule::Lifo,
        AllocationRule::Libr,
    ];
    for round in 0..1_000u32 {
        // Eight addresses with random starting balances, then random payments that never
        // exceed the payer's balance; the seed is one of the payments.
        let mut balances = [0u128; 9];
        let mut txs = Vec::new();
        let mut n = 1u32;
        for a in 1..=8u16 {
            let v = 1_000 + rng.below(1_000_000) as u128;
            balances[a as usize] = v;
            txs.push(atx(
                n,
                10 + a as u64,
                0,
                &eth(100 + a),
                0,
                &[(eth(100 + a), eth(a), tok(), v)],
            ));
            n += 1;
        }
        let mut seed = None;
        for step in 0..30u64 {
            let from = 1 + rng.below(8) as u16;
            let mut to = 1 + rng.below(8) as u16;
            if to == from {
                to = to % 8 + 1;
            }
            if balances[from as usize] == 0 {
                continue;
            }
            let amount = 1 + rng.below(balances[from as usize] as u64) as u128;
            balances[from as usize] -= amount;
            balances[to as usize] += amount;
            txs.push(atx(
                n,
                100 + step,
                0,
                &eth(from),
                0,
                &[(eth(from), eth(to), tok(), amount)],
            ));
            if seed.is_none() && step >= 3 {
                seed = Some((n, to));
            }
            n += 1;
        }
        let Some((seed_tx, seed_to_addr)) = seed else {
            continue;
        };
        let p = MemoryAccount::new(txs);
        let rule = rules[(round as usize) % rules.len()];
        let config = AccountTraceConfig {
            rule,
            max_hops: 1 + rng.below(6) as u32,
            ..fwd()
        };
        eprintln!("round {round} rule {rule:?} hops {}", config.max_hops);
        let backward = AccountTraceConfig {
            direction: Direction::Backward,
            ..config.clone()
        };
        let r = run(&p, seed_to(seed_to_addr, seed_tx), config).await;
        for l in &r.leads {
            assert!(l.seed_equivalent <= r.seed_amount, "{rule:?}: {l:?}");
        }
        eprintln!("round {round} backward");
        let r = run(&p, seed_to(seed_to_addr, seed_tx), backward).await;
        for l in &r.leads {
            assert!(
                l.seed_equivalent <= r.seed_amount,
                "backward {rule:?}: {l:?}"
            );
        }
    }
}

/// 2 sends 60 to 3 and 40 to 4; 4 already held 40 others and pays 70 to 3.
fn two_routes_one_mixed() -> MemoryAccount {
    MemoryAccount::new([
        atx(9, 90, 0, &eth(9), 0, &[(eth(9), eth(4), tok(), 40_000_000)]),
        victim_pays(),
        atx(
            2,
            101,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(3), tok(), 60_000_000)],
        ),
        atx(
            3,
            102,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(4), tok(), 40_000_000)],
        ),
        atx(
            4,
            103,
            0,
            &eth(4),
            0,
            &[(eth(4), eth(3), tok(), 70_000_000)],
        ),
    ])
}

/// An endpoint that takes more funds after its lead was made: the later part (35 of 4's
/// 70, pro-rata) is an allocation, so the lead's amount is no longer an on-chain fact.
#[tokio::test]
async fn an_endpoint_reached_again_through_a_mixed_wallet_is_an_allocation() {
    let p = two_routes_one_mixed();
    let labels = MemoryLabels::new([label(3, "Example Exchange", EntityCategory::Exchange)]);
    let r = run_with(&p, &labels, seed_to(2, 1), fwd()).await;
    let l = r.leads.iter().find(|l| l.address == Some(eth(3))).unwrap();
    assert_eq!(l.amount, 95_000_000);
    assert_eq!(l.mixed_in, Some(hash(4)), "{l:#?}");
    // Without the label, the same funds rest at 3: an allocation too.
    let r = run(&p, seed_to(2, 1), fwd()).await;
    let l = r.leads.iter().find(|l| l.address == Some(eth(3))).unwrap();
    assert_eq!(l.kind, LeadKind::AtRest);
    assert!(l.mixed_in.is_some());
    assert_eq!(l.confidence, Confidence::Medium);
}

/// Backward through a swap whose payer is at the hop limit: the funds are counted once
/// (the swap contract's targets were also reported as "hop limit" once: 200%).
#[tokio::test]
async fn backward_swaps_at_the_hop_limit_count_once() {
    let p = MemoryAccount::new([
        atx(
            40,
            90,
            0,
            &eth(40),
            0,
            &[(eth(40), eth(1), ether(), 2 * ETH)],
        ),
        atx(
            41,
            95,
            0,
            &eth(1),
            0,
            &[
                (eth(1), eth(7), ether(), 2 * ETH),
                (eth(7), eth(1), tok(), 100_000_000),
            ],
        ),
        atx(
            1,
            100,
            0,
            &eth(1),
            0,
            &[(eth(1), eth(2), tok(), 100_000_000)],
        ),
    ])
    .with_contract(&eth(7), Some("SwapRouter"));
    for max_hops in 1..4 {
        let r = run(&p, seed_to(2, 1), AccountTraceConfig { max_hops, ..back() }).await;
        assert!(
            r.leads.iter().all(|l| l.address != Some(eth(7))),
            "{:#?}",
            r.leads
        );
    }
}

/// A deposit address first reached at the hop limit (parked), then by a shorter route:
/// everything there is one deposit lead, not also "hop limit" (170%).
#[tokio::test]
async fn funds_parked_at_the_hop_limit_join_a_later_endpoint() {
    let p = MemoryAccount::new([
        victim_pays(),
        atx(
            2,
            101,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(5), tok(), 70_000_000)],
        ),
        atx(
            3,
            101,
            1,
            &eth(2),
            0,
            &[(eth(2), eth(7), tok(), 30_000_000)],
        ),
        atx(
            4,
            102,
            0,
            &eth(5),
            0,
            &[(eth(5), eth(6), tok(), 70_000_000)],
        ),
        atx(
            5,
            103,
            0,
            &eth(6),
            0,
            &[(eth(6), eth(3), tok(), 70_000_000)],
        ),
        atx(
            6,
            104,
            0,
            &eth(7),
            0,
            &[(eth(7), eth(3), tok(), 30_000_000)],
        ),
        atx(
            7,
            105,
            0,
            &eth(3),
            0,
            &[(eth(3), eth(4), tok(), 100_000_000)],
        ),
    ])
    .with_activity(&eth(4), 50_000, 80_000);
    let r = run(
        &p,
        seed_to(2, 1),
        AccountTraceConfig {
            max_hops: 3,
            ..fwd()
        },
    )
    .await;
    assert_eq!(r.leads.len(), 1, "{:#?}", r.leads);
    assert_eq!(r.leads[0].title, "Likely service: deposit address");
    assert_eq!(r.leads[0].amount, 100_000_000);
}

/// Random graphs with the things that end or redirect a branch: a busy hot wallet that
/// addresses sweep to, a labelled exchange, swaps at a router (both ways), small budgets
/// and minimums. Leads + fees + small branches = the seed, forward and backward.
#[tokio::test]
async fn random_graphs_with_services_and_swaps_always_balance() {
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    let rules = [
        AllocationRule::ProRata,
        AllocationRule::Fifo,
        AllocationRule::Lifo,
        AllocationRule::Libr,
    ];
    const HOT: u16 = 20;
    const EXCHANGE: u16 = 21;
    const ROUTER: u16 = 7;
    let labels = MemoryLabels::new([label(
        EXCHANGE,
        "Example Exchange",
        EntityCategory::Exchange,
    )]);
    for round in 0..600u32 {
        let users: Vec<u16> = vec![1, 2, 3, 4, 5, 6, 8, 9];
        let mut tokens = [0u128; 32];
        let mut ether_bal = [0u128; 32];
        let mut txs = Vec::new();
        let mut n = 1u32;
        for (i, a) in users.iter().enumerate() {
            let v = 1_000 + rng.below(1_000_000) as u128;
            tokens[*a as usize] = v;
            txs.push(atx(
                n,
                10 + i as u64,
                0,
                &eth(100 + a),
                0,
                &[(eth(100 + a), eth(*a), tok(), v)],
            ));
            n += 1;
            let e = 1_000 + rng.below(1_000_000) as u128;
            ether_bal[*a as usize] = e;
            txs.push(atx(
                n,
                10 + i as u64,
                1,
                &eth(200 + a),
                0,
                &[(eth(200 + a), eth(*a), ether(), e)],
            ));
            n += 1;
        }
        let mut seed = None;
        for step in 0..40u64 {
            let from = users[rng.below(users.len() as u64) as usize];
            let block = 100 + step;
            let fee = if rng.below(3) == 0 {
                rng.below(50) as u128
            } else {
                0
            };
            if ether_bal[from as usize] < fee {
                continue;
            }
            ether_bal[from as usize] -= fee;
            match rng.below(10) {
                // Swap tokens for ether at the router, or ether for tokens.
                0 | 1 if tokens[from as usize] > 0 && ether_bal[from as usize] > 0 => {
                    let (give, get): (ct_core::Asset, ct_core::Asset) = if rng.below(2) == 0 {
                        (tok(), ether())
                    } else {
                        (ether(), tok())
                    };
                    let bal = if give == tok() {
                        &mut tokens
                    } else {
                        &mut ether_bal
                    };
                    let x = 1 + rng.below(bal[from as usize] as u64) as u128;
                    bal[from as usize] -= x;
                    let y = 1 + rng.below(1_000_000) as u128;
                    let got_token = get == tok();
                    if get == tok() {
                        tokens[from as usize] += y
                    } else {
                        ether_bal[from as usize] += y
                    }
                    txs.push(atx(
                        n,
                        block,
                        0,
                        &eth(from),
                        fee,
                        &[
                            (eth(from), eth(ROUTER), give, x),
                            (eth(ROUTER), eth(from), get, y),
                        ],
                    ));
                    if seed.is_none() && step >= 3 && got_token {
                        seed = Some((n, from));
                    }
                }
                // Sweep everything to the hot wallet, or pay the exchange.
                2 | 3 if tokens[from as usize] > 0 => {
                    let to = if rng.below(2) == 0 { HOT } else { EXCHANGE };
                    let x = tokens[from as usize];
                    tokens[from as usize] = 0;
                    txs.push(atx(
                        n,
                        block,
                        0,
                        &eth(from),
                        fee,
                        &[(eth(from), eth(to), tok(), x)],
                    ));
                }
                _ if tokens[from as usize] > 0 => {
                    let mut to = users[rng.below(users.len() as u64) as usize];
                    if to == from {
                        to = users
                            [(users.iter().position(|u| *u == from).unwrap() + 1) % users.len()];
                    }
                    let x = 1 + rng.below(tokens[from as usize] as u64) as u128;
                    tokens[from as usize] -= x;
                    tokens[to as usize] += x;
                    txs.push(atx(
                        n,
                        block,
                        0,
                        &eth(from),
                        fee,
                        &[(eth(from), eth(to), tok(), x)],
                    ));
                    if seed.is_none() && step >= 3 {
                        seed = Some((n, to));
                    }
                }
                _ => continue,
            }
            n += 1;
        }
        let Some((seed_tx, seed_addr)) = seed else {
            continue;
        };
        let p = MemoryAccount::new(txs)
            .with_contract(&eth(ROUTER), Some("SwapRouter"))
            .with_activity(&eth(HOT), 50_000, 80_000);
        let rule = rules[(round as usize) % rules.len()];
        let config = AccountTraceConfig {
            rule,
            max_hops: 1 + rng.below(6) as u32,
            max_addresses: 1 + rng.below(20) as u32,
            min_amount: Some(1 + rng.below(3) as u128 * 1_000),
            ..fwd()
        };
        let seed = AccountSeed {
            tx_hash: hash(seed_tx),
            to: eth(seed_addr),
            token: Some(eth(500)),
        };
        let Ok(probe) = trace_account(&p, &labels, seed.clone(), config.clone(), &mut |_| {}).await
        else {
            continue; // the minimum is more than the seed
        };
        drop(probe);
        eprintln!(
            "round {round} rule {rule:?} hops {} addresses {}",
            config.max_hops, config.max_addresses
        );
        let backward = AccountTraceConfig {
            direction: Direction::Backward,
            ..config.clone()
        };
        for config in [config, backward] {
            let r = run_with(&p, &labels, seed.clone(), config).await;
            for l in &r.leads {
                assert!(l.seed_equivalent <= r.seed_amount, "{rule:?}: {l:?}");
            }
        }
    }
}

/// One transaction pays 3 and 4 from 2 (two Transfer events, logs 0 and 1). TronGrid's
/// TRC-20 list numbers each address's own transfers in it (4's is its first), the
/// transaction lookup numbers logs: the same transfer must still be recognised, or 4's
/// funds look mixed with a copy of themselves (and backward, "credited without a transfer").
fn two_payments_in_one_tx() -> MemoryAccount {
    MemoryAccount::new([
        victim_pays(),
        atx(
            2,
            101,
            0,
            &eth(2),
            0,
            &[
                (eth(2), eth(3), tok(), 60_000_000),
                (eth(2), eth(4), tok(), 40_000_000),
            ],
        ),
        atx(
            3,
            102,
            0,
            &eth(4),
            0,
            &[(eth(4), eth(5), tok(), 40_000_000)],
        ),
    ])
    .without_history_tx_index()
    .with_history_ordinals()
    .with_chain(ct_core::Chain::Tron)
}

#[tokio::test]
async fn transfers_numbered_differently_by_two_sources_are_one_transfer() {
    let p = two_payments_in_one_tx();
    let r = run(&p, seed_to(2, 1), fwd()).await;
    let l = r.leads.iter().find(|l| l.address == Some(eth(5))).unwrap();
    assert_eq!(l.amount, 40_000_000, "{:#?}", r.leads);
    assert_eq!(l.claim, Claim::Fact, "{l:#?}");
    assert!(
        r.leads.iter().all(|l| l.address != Some(eth(4))),
        "{:#?}",
        r.leads
    );
    // Seeded at the second transfer of the transaction (log 1, 4's first row).
    let r = run(&p, seed_to(4, 2), fwd()).await;
    assert_eq!(r.leads.len(), 1, "{:#?}", r.leads);
    assert_eq!(r.leads[0].claim, Claim::Fact);
    // Backward from 4 → 5: all of it from 2, then from 1.
    let r = run(&p, seed_to(5, 3), back()).await;
    // (The victim's own funding is not in the test data: that part ends at 1.)
    assert!(
        r.leads
            .iter()
            .all(|l| l.address == Some(eth(1)) || l.title != "Credited without a transfer"),
        "{:#?}",
        r.leads
    );
    let from_1: u128 = r
        .flows
        .iter()
        .filter(|f| f.from == eth(1))
        .map(|f| f.seed_equivalent)
        .sum();
    assert_eq!(from_1, 40_000_000, "{:#?}", r.flows);
}

/// Traced back from tokens paid by the swap contract itself (the seed's sender is the
/// pool): through what the recipient gave for them.
#[tokio::test]
async fn backward_from_a_swap_output_goes_through_the_swap() {
    let p = MemoryAccount::new([
        atx(
            40,
            90,
            0,
            &eth(40),
            0,
            &[(eth(40), eth(1), ether(), 2 * ETH)],
        ),
        atx(
            41,
            95,
            0,
            &eth(1),
            0,
            &[
                (eth(1), eth(7), ether(), 2 * ETH),
                (eth(7), eth(1), tok(), 100_000_000),
            ],
        ),
    ])
    .with_contract(&eth(7), Some("SwapRouter"));
    let r = run(&p, seed_to(1, 41), back()).await;
    assert_eq!(r.stats.swaps, 1, "{:#?}", r.leads);
    let l = r.leads.iter().find(|l| l.address == Some(eth(40))).unwrap();
    assert_eq!(l.amount, 2 * ETH);
}

/// Address poisoning: a look-alike address sends 2 (0.000002 tokens) of dust between the
/// traced funds' arrival and the payment of everything to 3. Every rule's amount is then an
/// allocation, but at least 100 of the payment is traced funds whatever the rule: the lead
/// says so (`certain`), and funds at rest are a fact again.
#[tokio::test]
async fn dust_does_not_make_amounts_allocations() {
    let p = MemoryAccount::new([
        victim_pays(),
        atx(8, 100, 1, &eth(8), 0, &[(eth(8), eth(2), tok(), 2)]),
        atx(
            2,
            101,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(3), tok(), 100_000_002)],
        ),
    ]);
    let r = run(&p, seed_to(2, 1), fwd()).await;
    let l = r.leads.iter().find(|l| l.address == Some(eth(3))).unwrap();
    assert_eq!(l.amount, 100_000_000);
    assert_eq!(l.certain, 100_000_000);
    assert!(
        l.mixed_in.is_some(),
        "where the dust came in is still recorded"
    );
    assert_eq!(l.claim, Claim::Fact, "{l:#?}");
    assert_eq!(l.confidence, Confidence::Certain);
    let f = r.flows.iter().find(|f| f.to == eth(3)).unwrap();
    assert_eq!(f.certain, 100_000_000);
    // At an exchange the identification keeps its claim; the amount is certain.
    let labels = MemoryLabels::new([label(3, "Example Exchange", EntityCategory::Exchange)]);
    let r = run_with(&p, &labels, seed_to(2, 1), fwd()).await;
    assert_eq!(r.leads[0].certain, r.leads[0].amount);
    assert!(matches!(r.leads[0].claim, Claim::Attribution { .. }));
    // Backward from 3: of the 100.000002 paid, at least 100 came from the victim's payment.
    let p = MemoryAccount::new([
        atx(
            50,
            90,
            0,
            &eth(50),
            0,
            &[(eth(50), eth(1), tok(), 100_000_000)],
        ),
        victim_pays(),
        atx(8, 100, 1, &eth(8), 0, &[(eth(8), eth(2), tok(), 2)]),
        atx(
            2,
            101,
            0,
            &eth(2),
            0,
            &[(eth(2), eth(3), tok(), 100_000_002)],
        ),
    ]);
    let r = run(&p, seed_to(3, 2), back()).await;
    let f = r.flows.iter().find(|f| f.from == eth(1)).unwrap();
    assert_eq!(f.certain, 100_000_000, "{:#?}", r.flows);
}

#[tokio::test]
async fn real_mixing_keeps_only_what_is_certain() {
    // 2 held 100 others before the 100 traced: 50 to 4 may be all others; of 150 to 5,
    // 50 must be traced.
    let p = mixed_wallet();
    for rule in [
        AllocationRule::ProRata,
        AllocationRule::Fifo,
        AllocationRule::Lifo,
        AllocationRule::Libr,
        AllocationRule::Poison,
    ] {
        let r = run(&p, seed_to(2, 1), AccountTraceConfig { rule, ..fwd() }).await;
        let certain = |n| -> u128 {
            r.leads
                .iter()
                .filter(|l| l.address == Some(eth(n)))
                .map(|l| l.certain)
                .sum()
        };
        assert_eq!((certain(4), certain(5)), (0, 50_000_000), "{rule:?}");
        assert!(r.leads.iter().all(|l| l.certain <= l.amount));
    }
}

/// The lower bound does not depend on the rule: what one rule's trace calls certain on a
/// transfer, every rule's trace carries on that transfer (forward and backward, no limits).
#[tokio::test]
async fn certain_amounts_hold_under_every_rule() {
    let mut rng = Rng(0x0DDB_1A5E_5BAD_5EED);
    let rules = [
        AllocationRule::ProRata,
        AllocationRule::Fifo,
        AllocationRule::Lifo,
        AllocationRule::Libr,
        AllocationRule::Poison,
    ];
    for _round in 0..300u32 {
        let mut balances = [0u128; 9];
        let mut txs = Vec::new();
        let mut n = 1u32;
        for a in 1..=8u16 {
            // Some addresses start with only dust.
            let v = if rng.below(3) == 0 {
                1 + rng.below(5) as u128
            } else {
                1_000 + rng.below(1_000_000) as u128
            };
            balances[a as usize] = v;
            txs.push(atx(
                n,
                10 + a as u64,
                0,
                &eth(100 + a),
                0,
                &[(eth(100 + a), eth(a), tok(), v)],
            ));
            n += 1;
        }
        let mut seed = None;
        for step in 0..30u64 {
            let from = 1 + rng.below(8) as u16;
            let mut to = 1 + rng.below(8) as u16;
            if to == from {
                to = to % 8 + 1;
            }
            if balances[from as usize] == 0 {
                continue;
            }
            // Often the whole balance (sweeps), else a random part.
            let amount = if rng.below(2) == 0 {
                balances[from as usize]
            } else {
                1 + rng.below(balances[from as usize] as u64) as u128
            };
            balances[from as usize] -= amount;
            balances[to as usize] += amount;
            txs.push(atx(
                n,
                100 + step,
                0,
                &eth(from),
                0,
                &[(eth(from), eth(to), tok(), amount)],
            ));
            if seed.is_none() && step >= 3 {
                seed = Some((n, to));
            }
            n += 1;
        }
        let Some((seed_tx, seed_addr)) = seed else {
            continue;
        };
        let p = MemoryAccount::new(txs);
        for direction in [Direction::Forward, Direction::Backward] {
            let mut per_rule = Vec::new();
            for rule in rules {
                let config = AccountTraceConfig {
                    direction,
                    rule,
                    max_hops: 100,
                    max_addresses: 1_000,
                    ..fwd()
                };
                let r = run(&p, seed_to(seed_addr, seed_tx), config).await;
                let mut m: std::collections::HashMap<(String, String, String), (u128, u128)> =
                    Default::default();
                for f in &r.flows {
                    let e = m
                        .entry((f.tx_hash.clone(), f.from.to_string(), f.to.to_string()))
                        .or_default();
                    e.0 += f.amount;
                    e.1 += f.certain;
                    assert!(f.certain <= f.amount, "{rule:?} {f:?}");
                }
                per_rule.push((rule, m));
            }
            for (ra, a) in &per_rule {
                for (k, (_, certain)) in a {
                    if *certain == 0 {
                        continue;
                    }
                    for (rb, b) in &per_rule {
                        let carried = b.get(k).map_or(0, |v| v.0);
                        assert!(
                            carried >= *certain,
                            "{direction:?}: {ra:?} says {certain} of {k:?} is certain, {rb:?} carries {carried}"
                        );
                    }
                }
            }
        }
    }
}
