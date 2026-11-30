//! Synthetic Ethereum and Tron fixtures for the UI's mock mode and tests
//! (`app/ui/fixtures/synthetic-*.json`), until recordings from the real adapters replace them.
//!
//! The real service and trace engine run on made-up chain data held in memory
//! (`ct_trace::account::testing::MemoryAccount`): every address, transaction hash and label
//! here is invented (labels come from a made-up pack, "Synthetic demo labels"). Only the
//! USDT token contracts are the real ones, so the assets look as they will.
//!
//! ```sh
//! cargo run -p ct-service --example synthetic_ui_fixtures -- app/ui/fixtures
//! ```

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use ct_core::{
    AccountSummary, AccountTx, Address, Amount, Asset, BlockRef, Chain, HistoryPage, Transfer,
    TransferKind,
};
use ct_providers::{AccountProvider, ProviderError};
use ct_service::views::{AccountAddressRequest, AccountTraceRequest, AccountTxRequest};
use ct_service::{AppService, ServiceConfig};
use ct_trace::Direction;
use ct_trace::account::AllocationRule;
use ct_trace::account::testing::MemoryAccount;
use ct_trace::testing::MemoryBitcoin;

/// Deterministic made-up hex (FNV-1a, then xorshift64*): addresses and hashes that look like
/// real ones but name nothing.
fn hex_of(name: &str, bytes: usize) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in name.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    let mut out = String::new();
    while out.len() < bytes * 2 {
        h ^= h >> 12;
        h ^= h << 25;
        h ^= h >> 27;
        out.push_str(&format!("{:016x}", h.wrapping_mul(0x2545_f491_4f6c_dd1d)));
    }
    out.truncate(bytes * 2);
    out
}

fn eth(name: &str) -> Address {
    Address::parse(Chain::Ethereum, &format!("0x{}", hex_of(name, 20))).expect("valid")
}

fn tron(name: &str) -> Address {
    Address::tron_from_hex(&hex_of(name, 20)).expect("valid")
}

fn ehash(name: &str) -> String {
    format!("0x{}", hex_of(&format!("tx:{name}"), 32))
}

fn thash(name: &str) -> String {
    hex_of(&format!("trontx:{name}"), 32)
}

const ETH: u128 = 1_000_000_000_000_000_000;
const MILLI_ETH: u128 = ETH / 1_000;
/// One USDT (6 decimals).
const USD: u128 = 1_000_000;
/// One TRX in sun.
const TRX: u128 = 1_000_000;

fn usdt_eth() -> Asset {
    Asset::token(
        Chain::Ethereum,
        Address::parse(
            Chain::Ethereum,
            "0xdac17f958d2ee523a2206206994597c13d831ec7",
        )
        .unwrap(),
        "USDT",
        6,
    )
}

fn usdt_tron() -> Asset {
    Asset::token(
        Chain::Tron,
        Address::parse(Chain::Tron, "TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t").unwrap(),
        "USDT",
        6,
    )
}

/// One movement: from, to, asset, amount.
type Move = (Address, Address, Asset, u128);

struct Chainer {
    chain: Chain,
    /// Height and time of block 0 of the scenario, and seconds per block.
    base: u64,
    time: u64,
    block_time: u64,
}

impl Chainer {
    #[allow(clippy::too_many_arguments)]
    fn tx(
        &self,
        hash: String,
        offset: i64,
        from: &Address,
        to: Option<&Address>,
        fee: u128,
        method: Option<&str>,
        moves: &[Move],
    ) -> AccountTx {
        let height = (self.base as i64 + offset) as u64;
        let time = (self.time as i64 + offset * self.block_time as i64) as u64;
        let transfers = moves
            .iter()
            .enumerate()
            .map(|(i, (f, t, asset, amount))| Transfer {
                tx_hash: hash.clone(),
                index: i as u32,
                block_height: height,
                tx_index: 3,
                time,
                from: f.clone(),
                to: t.clone(),
                asset: asset.clone(),
                amount: Amount::new(*amount, asset.decimals),
                kind: match (&asset.contract, f == from && i == 0) {
                    (Some(_), _) => TransferKind::Token,
                    (None, true) => TransferKind::Native,
                    (None, false) => TransferKind::Internal,
                },
            })
            .collect();
        AccountTx {
            chain: self.chain,
            hash,
            block: Some(BlockRef {
                height,
                hash: hex_of(&format!("block:{height}"), 32),
                time,
            }),
            tx_index: 3,
            from: from.clone(),
            to: to.cloned(),
            success: true,
            fee,
            method: method.map(str::to_string),
            transfers,
        }
    }

    /// A token transfer: the sender calls the token contract.
    fn token(&self, name: &str, offset: i64, m: Move, fee: u128) -> AccountTx {
        let contract = m.2.contract.clone().expect("a token");
        let from = m.0.clone();
        let hash = self.hash(name);
        self.tx(
            hash,
            offset,
            &from,
            Some(&contract),
            fee,
            Some("transfer"),
            &[m],
        )
    }

    /// A plain native payment.
    fn native(&self, name: &str, offset: i64, m: Move, fee: u128) -> AccountTx {
        let (from, to) = (m.0.clone(), m.1.clone());
        let hash = self.hash(name);
        self.tx(hash, offset, &from, Some(&to), fee, None, &[m])
    }

    fn hash(&self, name: &str) -> String {
        match self.chain {
            Chain::Tron => thash(name),
            _ => ehash(name),
        }
    }
}

/// `MemoryAccount` serves one chain's data; this says which, and gives addresses the native
/// balance and first/last activity their history implies.
struct OnChain(MemoryAccount, Chain);

#[async_trait]
impl AccountProvider for OnChain {
    fn name(&self) -> &str {
        "synthetic (made-up data in memory)"
    }
    fn chain(&self) -> Chain {
        self.1
    }
    async fn tip_height(&self) -> Result<u64, ProviderError> {
        self.0.tip_height().await
    }
    async fn account(&self, address: &Address) -> Result<AccountSummary, ProviderError> {
        let mut s = self.0.account(address).await?;
        let mut balance: i128 = 0;
        let mut times = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let h = self.0.history(address, None, cursor.as_deref()).await?;
            balance -= h.fees.iter().map(|f| f.amount as i128).sum::<i128>();
            for t in &h.transfers {
                let v = t.amount.raw as i128;
                balance += if &t.to == address { v } else { -v };
            }
            match h.next {
                Some(n) => cursor = Some(n),
                None => break,
            }
        }
        let mut cursor: Option<String> = None;
        loop {
            let r = self.0.recent(address, cursor.as_deref()).await?;
            times.extend(r.transfers.iter().map(|t| t.time));
            match r.next {
                Some(n) => cursor = Some(n),
                None => break,
            }
        }
        s.balance = balance.max(0) as u128;
        s.first_seen = times.iter().min().copied();
        s.last_seen = times.iter().max().copied();
        Ok(s)
    }
    async fn history(
        &self,
        address: &Address,
        token: Option<&Address>,
        cursor: Option<&str>,
    ) -> Result<HistoryPage, ProviderError> {
        self.0.history(address, token, cursor).await
    }
    async fn tx(&self, hash: &str) -> Result<AccountTx, ProviderError> {
        self.0.tx(hash).await
    }
    async fn recent(
        &self,
        address: &Address,
        cursor: Option<&str>,
    ) -> Result<HistoryPage, ProviderError> {
        self.0.recent(address, cursor).await
    }
}

fn labels_pack(dir: &Path) {
    let pack = format!(
        r#"[pack]
id = "synthetic-demo"
title = "Synthetic demo labels (made up, not real)"
source = "made up for the UI demo data (app/ui/fixtures/synthetic-*.json)"
licence = "Apache-2.0 (made-up test data)"
category = "exchange"
confidence = "high"

[[group]]
entity = "Example Exchange"
ethereum = ["{x}"]
tron = ["{xt}"]

[[group]]
entity = "Example DEX USDT/ETH pool"
category = "dex"
ethereum = ["{pool}", "{pool2}"]

[[group]]
entity = "Example DEX router"
category = "dex"
ethereum = ["{router}"]

[[group]]
entity = "Example scam wallet"
category = "scam"
ethereum = ["{b}"]
"#,
        x = eth("exchange-hot"),
        xt = tron("exchange-hot"),
        pool = eth("pool"),
        pool2 = eth("pool2"),
        router = eth("router"),
        b = eth("b"),
    );
    std::fs::write(dir.join("synthetic-demo.toml"), pack).expect("write label pack");
}

fn ethereum() -> MemoryAccount {
    let c = Chainer {
        chain: Chain::Ethereum,
        base: 21_300_000,
        time: 1_733_000_000,
        block_time: 12,
    };
    let (usdt, ether) = (usdt_eth(), Asset::native(Chain::Ethereum));
    let a = |n: &str| eth(n);
    let gas = 3 * MILLI_ETH / 10;
    let mut txs = vec![
        // --- before the seed: what the victim held, and the scammer's other funds -----------
        c.native(
            "x-to-v",
            -400,
            (a("exchange-hot"), a("v"), ether.clone(), 61 * ETH),
            gas,
        ),
        c.token(
            "busy-to-m",
            -500,
            (a("busy"), a("m"), usdt.clone(), 80_000 * USD),
            gas,
        ),
        c.token(
            "x-to-h2",
            -160,
            (a("exchange-hot"), a("h2"), usdt.clone(), 30_000 * USD),
            gas,
        ),
        c.token(
            "h2-to-h1",
            -150,
            (a("h2"), a("h1"), usdt.clone(), 30_000 * USD),
            gas,
        ),
        c.token(
            "m-to-v",
            -210,
            (a("m"), a("v"), usdt.clone(), 100_000 * USD),
            gas,
        ),
        c.token(
            "h1-to-v",
            -100,
            (a("h1"), a("v"), usdt.clone(), 30_000 * USD),
            gas,
        ),
        c.tx(
            ehash("v-swap"),
            -300,
            &a("v"),
            Some(&a("router")),
            6 * MILLI_ETH,
            Some("swapExactETHForTokens"),
            &[
                (a("v"), a("router"), ether.clone(), 60 * ETH),
                (a("pool2"), a("v"), usdt.clone(), 150_000 * USD),
            ],
        ),
        c.token(
            "o-to-s",
            0,
            (a("o"), a("s"), usdt.clone(), 20_000 * USD),
            gas,
        ),
        c.native(
            "f-to-s",
            -10,
            (a("f"), a("s"), ether.clone(), 200 * MILLI_ETH),
            gas,
        ),
        c.native(
            "f-to-a",
            5,
            (a("f"), a("a"), ether.clone(), 50 * MILLI_ETH),
            gas,
        ),
        c.native(
            "n-to-d",
            10,
            (a("n"), a("d"), ether.clone(), 2_500 * MILLI_ETH),
            gas,
        ),
        c.native(
            "d-sweep-1",
            12,
            (
                a("d"),
                a("exchange-hot"),
                ether.clone(),
                2_500 * MILLI_ETH - 4 * MILLI_ETH / 10,
            ),
            4 * MILLI_ETH / 10,
        ),
        // --- the seed: the victim pays the scammer 250,000 USDT ----------------------------------
        c.token(
            "seed",
            20,
            (a("v"), a("s"), usdt.clone(), 250_000 * USD),
            gas,
        ),
        // --- the scammer spreads it --------------------------------------------------------------
        c.token(
            "s-to-a",
            40,
            (a("s"), a("a"), usdt.clone(), 120_000 * USD),
            gas,
        ),
        c.token(
            "s-to-b",
            41,
            (a("s"), a("b"), usdt.clone(), 100_000 * USD),
            gas,
        ),
        c.token(
            "s-to-c",
            42,
            (a("s"), a("c"), usdt.clone(), 45_000 * USD),
            gas,
        ),
        c.token("s-to-q", 43, (a("s"), a("q"), usdt.clone(), 50 * USD), gas),
        // A swaps its USDT for ETH at a DEX (pool pays the router, the router pays A).
        c.tx(
            ehash("a-swap"),
            60,
            &a("a"),
            Some(&a("router")),
            42 * MILLI_ETH / 10,
            Some("swapExactTokensForETH"),
            &[
                (a("a"), a("pool"), usdt.clone(), 100_000 * USD),
                (a("router"), a("a"), ether.clone(), 33_300 * MILLI_ETH),
            ],
        ),
        c.token(
            "a-to-y",
            61,
            (a("a"), a("y"), usdt.clone(), 20_000 * USD),
            gas,
        ),
        // … and pays the ETH to a deposit address, which sweeps it to the exchange.
        c.native(
            "a-to-d",
            75,
            (a("a"), a("d"), ether.clone(), 33_200 * MILLI_ETH),
            4 * MILLI_ETH / 10,
        ),
        c.native(
            "d-sweep-2",
            90,
            (
                a("d"),
                a("exchange-hot"),
                ether.clone(),
                33_200 * MILLI_ETH - 4 * MILLI_ETH / 10,
            ),
            4 * MILLI_ETH / 10,
        ),
        // B (labelled as a scam wallet: followed through) splits its share.
        c.token(
            "b-to-e",
            50,
            (a("b"), a("e"), usdt.clone(), 60_000 * USD),
            gas,
        ),
        c.token(
            "b-to-g",
            52,
            (a("b"), a("g"), usdt.clone(), 40_000 * USD),
            gas,
        ),
        c.token(
            "e-to-vault",
            80,
            (a("e"), a("vault"), usdt.clone(), 60_000 * USD),
            gas,
        ),
        c.token(
            "g-to-g2",
            95,
            (a("g"), a("g2"), usdt.clone(), 39_000 * USD),
            gas,
        ),
        // C passes its share through a run of fresh addresses.
        c.token(
            "c-to-c1",
            100,
            (a("c"), a("c1"), usdt.clone(), 45_000 * USD),
            gas,
        ),
        c.token(
            "c1-to-c2",
            110,
            (a("c1"), a("c2"), usdt.clone(), 45_000 * USD),
            gas,
        ),
        c.token(
            "c2-to-c3",
            120,
            (a("c2"), a("c3"), usdt.clone(), 45_000 * USD),
            gas,
        ),
        c.token(
            "c3-to-c4",
            130,
            (a("c3"), a("c4"), usdt.clone(), 45_000 * USD),
            gas,
        ),
        c.token(
            "c4-to-w",
            140,
            (a("c4"), a("busy"), usdt.clone(), 30_000 * USD),
            gas,
        ),
        c.token(
            "c4-to-z1",
            141,
            (a("c4"), a("z1"), usdt.clone(), 15_000 * USD),
            gas,
        ),
        c.token(
            "z1-to-z2",
            150,
            (a("z1"), a("z2"), usdt.clone(), 15_000 * USD),
            gas,
        ),
        c.token(
            "z2-to-z3",
            160,
            (a("z2"), a("z3"), usdt.clone(), 15_000 * USD),
            gas,
        ),
        c.token(
            "z3-to-z4",
            170,
            (a("z3"), a("z4"), usdt.clone(), 15_000 * USD),
            gas,
        ),
    ];
    // A transaction that failed: it paid its fee and moved nothing.
    let mut failed = c.token(
        "s-failed",
        44,
        (a("s"), a("q"), usdt.clone(), 9_000 * USD),
        gas,
    );
    failed.success = false;
    failed.transfers.clear();
    txs.push(failed);
    MemoryAccount::new(txs)
        .with_contract(&a("router"), Some("ExampleRouter02"))
        .with_contract(&a("pool"), Some("ExamplePair"))
        .with_contract(&a("pool2"), Some("ExamplePair"))
        .with_contract(&a("vault"), Some("TokenVault"))
        .with_contract(&usdt.contract.clone().unwrap(), Some("TetherToken"))
        .with_activity(&a("busy"), 48_000, 210_000)
        .with_activity(&a("exchange-hot"), 2_400_000, 9_800_000)
}

fn tron_data() -> MemoryAccount {
    let c = Chainer {
        chain: Chain::Tron,
        base: 67_000_000,
        time: 1_733_100_000,
        block_time: 3,
    };
    let (usdt, trx) = (usdt_tron(), Asset::native(Chain::Tron));
    let t = |n: &str| tron(n);
    let energy = 13 * TRX + 400_000;
    // Tron's "black hole" address issues tokens (the mint).
    let mint = Address::parse(Chain::Tron, "T9yD14Nj9j7xAB4dbGeiX9h8unkKHxuWwb").unwrap();
    let mut issue = c.token(
        "mint",
        -1_000,
        (t("zero"), t("vt"), usdt.clone(), 60_000 * USD),
        energy,
    );
    issue.transfers[0].from = mint;
    issue.from = t("issuer");
    MemoryAccount::new([
        issue,
        c.native(
            "bt-gas-dt",
            -900,
            (t("busy"), t("dt"), trx.clone(), 30 * TRX),
            TRX,
        ),
        c.token(
            "nt-to-dt",
            -800,
            (t("nt"), t("dt"), usdt.clone(), 1_200 * USD),
            energy,
        ),
        c.token(
            "dt-sweep-1",
            -700,
            (t("dt"), t("busy"), usdt.clone(), 1_200 * USD),
            energy,
        ),
        c.token(
            "seed",
            0,
            (t("vt"), t("st"), usdt.clone(), 50_000 * USD),
            energy,
        ),
        c.token(
            "st-to-xt",
            100,
            (t("st"), t("exchange-hot"), usdt.clone(), 30_000 * USD),
            energy,
        ),
        c.token(
            "st-to-dt",
            120,
            (t("st"), t("dt"), usdt.clone(), 19_990 * USD),
            energy,
        ),
        c.token(
            "dt-sweep-2",
            400,
            (t("dt"), t("busy"), usdt.clone(), 19_990 * USD),
            energy,
        ),
    ])
    .with_contract(&usdt.contract.clone().unwrap(), Some("TetherToken"))
    .with_activity(&t("busy"), 80_000, 500_000)
    .with_activity(&t("exchange-hot"), 1_900_000, 7_400_000)
}

fn write(dir: &Path, name: &str, value: &impl serde::Serialize) {
    // Same form as the recorded fixtures: compact JSON, keys sorted.
    let v = serde_json::to_value(value).expect("serialise");
    let path = dir.join(format!("synthetic-{name}.json"));
    std::fs::write(&path, serde_json::to_string(&v).expect("json")).expect("write fixture");
    println!("wrote {}", path.display());
}

fn trace_req(chain: Chain, hash: String, to: &Address, token: &Asset) -> AccountTraceRequest {
    AccountTraceRequest {
        chain,
        hash,
        to: to.to_string(),
        token: token.contract.as_ref().map(ToString::to_string),
        direction: Direction::Forward,
        max_hops: None,
        max_addresses: None,
        max_history: None,
        min_units: None,
        rule: None,
        check_addresses: None,
        share_units: None,
        mixed_in: None,
        continued_from: None,
        as_of_height: None,
    }
}

#[tokio::main]
async fn main() {
    let out = PathBuf::from(
        std::env::args()
            .nth(1)
            .unwrap_or_else(|| "app/ui/fixtures".into()),
    );
    let labels = std::env::temp_dir().join(format!("ct-synthetic-labels-{}", std::process::id()));
    std::fs::create_dir_all(&labels).expect("temp dir");
    labels_pack(&labels);
    let service = || {
        AppService::with_provider(
            Box::new(MemoryBitcoin::new([])),
            ServiceConfig {
                extra_labels: Some(labels.clone()),
                no_cache: true,
                ..Default::default()
            },
            None,
        )
        .expect("service")
    };
    let s = service()
        .with_account_provider(Box::new(OnChain(ethereum(), Chain::Ethereum)))
        .with_account_provider(Box::new(OnChain(tron_data(), Chain::Tron)));

    // Transactions.
    for (name, chain, hash) in [
        ("eth_tx_payment", Chain::Ethereum, ehash("seed")),
        ("eth_tx_swap", Chain::Ethereum, ehash("a-swap")),
        ("eth_tx_failed", Chain::Ethereum, ehash("s-failed")),
        ("tron_tx_payment", Chain::Tron, thash("seed")),
    ] {
        let v = s
            .account_tx(AccountTxRequest { chain, hash })
            .await
            .expect("account_tx");
        write(&out, name, &v);
    }

    // Traces.
    let usdt = usdt_eth();
    let fwd = trace_req(Chain::Ethereum, ehash("seed"), &eth("s"), &usdt);
    let t = s
        .account_trace(fwd.clone(), &mut |_| {})
        .await
        .expect("trace");
    write(&out, "eth_trace_forward", &t);
    assert_eq!(
        t.report.accounted(),
        t.report.seed_amount + t.report.stats.over_allocated
    );
    assert!(t.report.stats.swaps >= 1, "the forward trace has a swap");
    let poison = AccountTraceRequest {
        rule: Some(AllocationRule::Poison),
        ..fwd.clone()
    };
    let t = s.account_trace(poison, &mut |_| {}).await.expect("trace");
    write(&out, "eth_trace_forward_poison", &t);
    // Poison: the amounts are upper bounds (whole payments), more than their seed equivalents.
    let seed_asset = |l: &&ct_trace::account::AccountLead| l.asset == t.report.seed_asset;
    let amounts: u128 = t
        .report
        .leads
        .iter()
        .filter(seed_asset)
        .map(|l| l.amount)
        .sum();
    let equivs: u128 = t
        .report
        .leads
        .iter()
        .filter(seed_asset)
        .map(|l| l.seed_equivalent)
        .sum();
    assert!(amounts > equivs, "poison amounts are upper bounds");
    let back = AccountTraceRequest {
        direction: Direction::Backward,
        ..fwd
    };
    let t = s.account_trace(back, &mut |_| {}).await.expect("trace");
    write(&out, "eth_trace_backward", &t);
    let tr = trace_req(Chain::Tron, thash("seed"), &tron("st"), &usdt_tron());
    let t = s
        .account_trace(tr.clone(), &mut |_| {})
        .await
        .expect("trace");
    assert_eq!(
        t.report.accounted(),
        t.report.seed_amount + t.report.stats.over_allocated
    );
    write(&out, "tron_trace_forward", &t);
    let back = AccountTraceRequest {
        direction: Direction::Backward,
        ..tr
    };
    let t = s.account_trace(back, &mut |_| {}).await.expect("trace");
    assert!(
        t.report
            .leads
            .iter()
            .any(|l| l.title == "Newly issued USDT")
    );
    write(&out, "tron_trace_backward", &t);

    // Address pages (a short page size for the Ethereum one, to show paging).
    let s = service()
        .with_account_provider(Box::new(OnChain(ethereum().with_page(5), Chain::Ethereum)))
        .with_account_provider(Box::new(OnChain(tron_data(), Chain::Tron)));
    let page = |chain, address: &Address, cursor: Option<String>| AccountAddressRequest {
        chain,
        address: address.to_string(),
        cursor,
    };
    let a = s
        .account_address(page(Chain::Ethereum, &eth("s"), None))
        .await
        .expect("address");
    let next = a.next.clone();
    write(&out, "eth_address", &a);
    let a = s
        .account_address(page(Chain::Ethereum, &eth("s"), next))
        .await
        .expect("address");
    write(&out, "eth_address_page2", &a);
    let a = s
        .account_address(page(Chain::Tron, &tron("dt"), None))
        .await
        .expect("address");
    write(&out, "tron_address", &a);
    let _ = std::fs::remove_dir_all(&labels);
}
