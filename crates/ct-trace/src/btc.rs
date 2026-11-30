//! Bitcoin tracing.
//!
//! Value is followed largest-first, so a limited budget is spent on the biggest flows.
//! Allocation is pro-rata (`docs/TRACING.md` §5): a transaction's traced share of its
//! inputs is passed to each output in proportion to the output's value. Fees and rounding
//! are recorded, so leads + fees + dust always add up to the seed amount.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use ct_core::{
    Address, AddressSummary, Chain, Claim, Confidence, EntityCategory, Label, OutputSpend, UtxoTx,
};
use ct_heuristics::btc::coinjoin::{change_pairs, is_standard_denomination};
use ct_heuristics::btc::dormancy::SAMPLE_INPUTS;
use ct_heuristics::btc::lightning::channel_close;
use ct_heuristics::btc::{
    Dormancy, TxShape, classify, detect_change, dormancy, is_peel_step, service_from_summary,
};
use ct_providers::{BitcoinProvider, ProviderError};
use serde::{Deserialize, Serialize};

use crate::labels::LabelLookup;
use crate::report::{
    Direction, Flow, FlowRole, LabelSeen, Lead, LeadKind, Progress, SMALL_BRANCHES_LISTED,
    SeedOutput, SmallBranch, StopReason, TraceConfig, TraceReport, TraceStats,
};

/// Where a trace starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "seed", rename_all = "snake_case")]
pub enum Seed {
    /// One output of a transaction.
    Output { txid: String, vout: u32 },
    /// The outputs of `txid` paying `address` (e.g. a victim's payment to a scammer).
    Payment { txid: String, address: Address },
    /// The whole transaction: all outputs (forward) or all inputs (backward).
    Tx { txid: String },
}

impl Seed {
    pub fn txid(&self) -> &str {
        match self {
            Seed::Output { txid, .. } | Seed::Payment { txid, .. } | Seed::Tx { txid } => txid,
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Seed::Output { txid, vout } => format!("{txid}:{vout}"),
            Seed::Payment { txid, address } => format!("{txid} → {address}"),
            Seed::Tx { txid } => txid.clone(),
        }
    }
}

/// Run a trace. Fails only if the seed itself cannot be loaded; later failures become
/// "unexplored" leads.
/// Branches under 0.1% of the traced amount are not followed, and none under 1,000 sats,
/// except for tiny traces (under 100,000 sats), where the floor is 1% of the amount.
pub fn default_min_amount(seed_amount: u64) -> u64 {
    let floor = if seed_amount >= 100_000 {
        1_000
    } else {
        (seed_amount / 100).max(1)
    };
    (seed_amount / 1_000).max(floor)
}

pub async fn trace_bitcoin(
    provider: &dyn BitcoinProvider,
    labels: &dyn LabelLookup,
    seed: Seed,
    config: TraceConfig,
    progress: &mut (dyn FnMut(Progress) + Send),
) -> Result<TraceReport, ProviderError> {
    let mut t = Tracer {
        provider,
        labels,
        config: config.clone(),
        txs: HashMap::new(),
        spends: HashMap::new(),
        summaries: HashMap::new(),
        failed_checks: HashMap::new(),
        budget_branches: 0,
        pure: HashSet::new(),
        verdicts: HashMap::new(),
        sample_failed: None,
        shapes: HashMap::new(),
        samples: HashMap::new(),
        leads: Vec::new(),
        lead_index: HashMap::new(),
        flows: Vec::new(),
        labels_seen: Vec::new(),
        stats: TraceStats::default(),
        via: None,
        mixed_in: None,
        whole_tx_seed: matches!(seed, Seed::Tx { .. }),
        small: Vec::new(),
        start_addresses: HashSet::new(),
    };
    let seed_tx = t.tx(seed.txid()).await?;
    if let Some(h) = config.as_of_height {
        match &seed_tx.block {
            Some(b) if b.height <= h => {}
            Some(b) => {
                return Err(ProviderError::InvalidInput(format!(
                    "transaction {} is in block {}, after block {h}: it did not exist yet",
                    seed_tx.txid, b.height
                )));
            }
            None => {
                return Err(ProviderError::InvalidInput(format!(
                    "transaction {} is not confirmed: it is not in the chain as of block {h}",
                    seed_tx.txid
                )));
            }
        }
    }
    let seed_outputs: Vec<(u32, Option<Address>, u64)> = match &seed {
        Seed::Output { vout, .. } => {
            let o = seed_tx
                .outputs
                .iter()
                .find(|o| o.index == *vout)
                .ok_or_else(|| {
                    ProviderError::InvalidInput(format!(
                        "transaction {} has no output {vout}: its outputs are #0 to #{}",
                        seed_tx.txid,
                        seed_tx.outputs.len().saturating_sub(1)
                    ))
                })?;
            vec![(o.index, o.address.clone(), o.value)]
        }
        Seed::Payment { address, .. } => {
            let outs: Vec<_> = seed_tx
                .outputs
                .iter()
                .filter(|o| o.address.as_ref() == Some(address))
                .map(|o| (o.index, o.address.clone(), o.value))
                .collect();
            if outs.is_empty() {
                return Err(ProviderError::InvalidInput(format!(
                    "transaction {} does not pay {address}",
                    seed_tx.txid
                )));
            }
            outs
        }
        Seed::Tx { .. } => seed_tx
            .outputs
            .iter()
            .filter(|o| o.script_type.is_spendable() && o.value > 0)
            .map(|o| (o.index, o.address.clone(), o.value))
            .collect(),
    };
    let full_amount: u64 = match (config.direction, &seed) {
        (Direction::Backward, Seed::Tx { .. }) => seed_tx.total_out(),
        _ => seed_outputs.iter().map(|(_, _, v)| v).sum(),
    };
    // Continuing an earlier trace: only its share of the seed is followed. A share larger
    // than the seed means the continuation was set up wrongly: say so, never clip silently.
    if config.seed_share == Some(0) {
        return Err(ProviderError::InvalidInput(
            "the share to follow is 0 sats: there is nothing to trace".into(),
        ));
    }
    if let Some(share) = config.seed_share
        && share > full_amount
    {
        return Err(ProviderError::InvalidInput(format!(
            "the share to follow ({share} sats) is larger than the start ({full_amount} sats)"
        )));
    }
    let seed_amount = config.seed_share.unwrap_or(full_amount);
    // Following only a share of the seed: the rest of it is other funds, so amounts are
    // allocations from the start (named by the earlier trace's mixing if known).
    let carried_mixing = config
        .mixed_in
        .clone()
        .or_else(|| (seed_amount < full_amount).then(|| seed_tx.txid.clone()));
    // The seed outputs' traced amounts: their values, scaled to the share (remainder to the
    // first so they add up exactly).
    let traced_values: Vec<u64> = {
        let mut v: Vec<u64> = seed_outputs
            .iter()
            .map(|(_, _, value)| {
                (*value as u128 * seed_amount as u128 / full_amount.max(1) as u128) as u64
            })
            .collect();
        let rest = seed_amount.saturating_sub(v.iter().sum::<u64>());
        if let Some(first) = v.first_mut() {
            *first += rest;
        }
        v
    };
    let min_amount = config
        .min_amount
        .unwrap_or_else(|| default_min_amount(seed_amount));
    if min_amount > seed_amount {
        return Err(ProviderError::InvalidInput(format!(
            "the minimum branch size ({min_amount} sats) is larger than the amount traced ({seed_amount} sats): nothing would be followed"
        )));
    }
    let seed_list: Vec<SeedOutput> = seed_outputs
        .iter()
        .zip(traced_values.iter())
        .map(|((vout, address, amount), traced)| SeedOutput {
            txid: seed_tx.txid.clone(),
            vout: *vout,
            address: address.clone(),
            amount: *amount,
            time: block_time(&seed_tx),
            traced: *traced,
        })
        .collect();

    // A label on the start address is reported too (it never stops the trace there).
    // Forward from a whole transaction, its outputs are checked as endpoints instead.
    // The start's own addresses are never endpoints: the chosen output's address, or for a
    // whole transaction the sender's (its input addresses: change back to them is theirs).
    t.start_addresses = if t.whole_tx_seed {
        seed_tx
            .inputs
            .iter()
            .filter_map(|i| i.address.clone())
            .collect()
    } else {
        seed_outputs
            .iter()
            .filter_map(|(_, a, _)| a.clone())
            .collect()
    };
    let start_outputs: &[(u32, Option<Address>, u64)] =
        if t.whole_tx_seed && config.direction == Direction::Forward {
            &[]
        } else {
            &seed_outputs
        };
    for (_, address, _) in start_outputs {
        if let Some(a) = address
            && let Some(l) = labels.lookup(a)
        {
            t.saw_label(l);
        }
    }
    match config.direction {
        Direction::Forward => {
            if carried_mixing.is_none() {
                for (vout, _, _) in &seed_outputs {
                    t.pure.insert(format!("{}:{vout}", seed_tx.txid));
                }
            }
            let coins = seed_outputs
                .into_iter()
                .zip(traced_values.iter())
                .map(|((vout, address, _), traced)| Coin {
                    txid: seed_tx.txid.clone(),
                    vout,
                    address,
                    amount: *traced,
                    hop: 0,
                    depth: 0,
                    on_chain: false,
                    time: block_time(&seed_tx),
                    path: vec![seed_tx.txid.clone()],
                    mixed_at: carried_mixing.clone(),
                })
                .collect();
            t.forward(coins, min_amount, progress).await;
        }
        Direction::Backward => {
            // A whole transaction is traced back as one receiver: the transaction itself.
            let receivers = match &seed {
                Seed::Tx { .. } => vec![Receiver {
                    address: None,
                    coin: Some(seed_tx.txid.clone()),
                    amount: seed_amount,
                }],
                _ => seed_outputs
                    .iter()
                    .zip(traced_values.iter())
                    .map(|((vout, address, _), traced)| Receiver {
                        address: address.clone(),
                        coin: Some(format!("{}:{vout}", seed_tx.txid)),
                        amount: *traced,
                    })
                    .collect(),
            };
            let source = Source {
                txid: seed_tx.txid.clone(),
                hop: 0,
                receivers,
                path: vec![seed_tx.txid.clone()],
                mixed_at: carried_mixing.clone(),
            };
            t.backward(vec![source], min_amount, progress).await;
        }
    }

    let mut leads = std::mem::take(&mut t.leads);
    // A route through a transaction that is not confirmed yet can still disappear (replaced
    // or dropped): such leads are at most Medium and say so.
    let unconfirmed: HashSet<&str> = t
        .txs
        .values()
        .filter(|x| x.block.is_none())
        .map(|x| x.txid.as_str())
        .collect();
    for l in &mut leads {
        let Some(u) = l.path.iter().find(|p| unconfirmed.contains(p.as_str())) else {
            continue;
        };
        let why = format!(
            "transaction {u} on the route is not confirmed yet: it can still be replaced or dropped"
        );
        l.claim = match l.claim.clone() {
            Claim::Fact => Claim::Inference {
                heuristic: "unconfirmed".into(),
                confidence: Confidence::Medium,
                evidence: vec![why],
            },
            Claim::Inference {
                heuristic,
                confidence,
                mut evidence,
            } => {
                if heuristic != "unconfirmed" {
                    evidence.push(why);
                }
                Claim::Inference {
                    heuristic,
                    confidence: confidence.min(Confidence::Medium),
                    evidence,
                }
            }
            // A label is still the label: the title says the route may not hold.
            other => {
                if !l.title.contains("unconfirmed") {
                    l.title
                        .push_str(" (reached through an unconfirmed transaction)");
                }
                other
            }
        };
        l.confidence = l
            .confidence
            .min(l.claim.confidence())
            .min(Confidence::Medium);
    }
    // A lead reached by several routes: if the mixing happened on another route than the
    // one shown (the shortest), say so, so its transaction is not looked for on this path.
    for l in &mut leads {
        if let (Some(m), Claim::Inference { evidence, .. }) = (&l.mixed_in, &mut l.claim)
            && !l.path.contains(m)
            && l.txid.as_deref() != Some(m.as_str())
            && carried_mixing.as_ref() != Some(m)
        {
            evidence.push(format!(
                "transaction {m} is on another route that also reaches this lead, not on the route shown"
            ));
        }
    }
    leads.sort_by(|a, b| b.amount.cmp(&a.amount).then(a.hops.cmp(&b.hops)));
    Ok(TraceReport {
        direction: config.direction,
        seed: seed.describe(),
        seed_amount,
        seed_outputs: seed_list,
        allocation: "pro_rata".into(),
        min_amount,
        config,
        leads,
        flows: merge_flows(t.flows),
        labels_seen: t.labels_seen,
        stats: t.stats,
        small_branches: {
            let mut b = t.small;
            b.sort_by(|x, y| y.amount.cmp(&x.amount).then(x.hop.cmp(&y.hop)));
            b.truncate(SMALL_BRANCHES_LISTED);
            b
        },
    })
}

/// A traced amount sitting in one transaction output (forward).
#[derive(Debug, Clone)]
struct Coin {
    txid: String,
    vout: u32,
    address: Option<Address>,
    amount: u64,
    hop: u32,
    /// Hops that count toward `max_hops`: peel-chain steps along the change do not (a
    /// peel chain is one flow, however long).
    depth: u32,
    /// The change of a peel-chain step: where it goes is fetched outside the transaction
    /// budget (up to `MAX_CHAIN_TXS`).
    on_chain: bool,
    time: Option<u64>,
    path: Vec<String>,
    /// First transaction where the traced funds reaching this coin were mixed with others.
    mixed_at: Option<String>,
}

/// Traced funds received by one output, whose origin is followed backward.
#[derive(Debug, Clone)]
struct Receiver {
    address: Option<Address>,
    /// `txid:vout` of that output, or a bare txid when the receiver is a whole transaction
    /// (a backward trace of every input of a transaction).
    coin: Option<String>,
    amount: u64,
}

impl Receiver {
    fn vout(&self) -> Option<u32> {
        self.coin.as_ref()?.rsplit_once(':')?.1.parse().ok()
    }
}

/// A transaction whose inputs funded traced outputs (backward). The outputs it funded are
/// kept apart, so each one is credited only with what it received.
#[derive(Debug, Clone)]
struct Source {
    txid: String,
    hop: u32,
    receivers: Vec<Receiver>,
    path: Vec<String>,
    /// First transaction (from the seed) where the traced funds were shared with outputs
    /// that are not traced, so amounts became pro-rata shares.
    mixed_at: Option<String>,
}

impl Source {
    fn amount(&self) -> u64 {
        self.receivers.iter().map(|r| r.amount).sum()
    }
}

struct Tracer<'a> {
    provider: &'a dyn BitcoinProvider,
    labels: &'a dyn LabelLookup,
    config: TraceConfig,
    txs: HashMap<String, UtxoTx>,
    spends: HashMap<String, Vec<OutputSpend>>,
    summaries: HashMap<Address, Option<AddressSummary>>,
    /// Address checks that failed in this trace, so the same address fails the same way.
    failed_checks: HashMap<Address, StopReason>,
    /// Branches cut by the transaction budget so far.
    budget_branches: u32,
    /// Coins whose whole value is traced funds never mixed with others (forward): only such
    /// inputs count as traced when deciding whether a transaction mixes.
    pure: HashSet<String>,
    /// The service verdict per transaction (decided once: every traced input of a sweep
    /// gets the same answer).
    verdicts: HashMap<String, (Option<Confidence>, Option<String>)>,
    /// Each transaction's shape, classified once (a sweep is reached by every input).
    shapes: HashMap<String, TxShape>,
    /// A sample lookup (input ages, CoinJoin or coinbase origins) failed while deciding a
    /// transaction's shape: that decision is not trustworthy.
    sample_failed: Option<StopReason>,
    /// Transactions fetched only to look at, outside the trace's budget (`sample_tx`).
    samples: HashMap<String, UtxoTx>,
    leads: Vec<Lead>,
    lead_index: HashMap<String, usize>,
    flows: Vec<Flow>,
    labels_seen: Vec<LabelSeen>,
    stats: TraceStats,
    /// Address currently being processed; stamped on leads as `via`.
    via: Option<Address>,
    /// Mixing on the way to the coin being processed; stamped on leads as `mixed_in`.
    mixed_in: Option<String>,
    /// The trace starts from a whole transaction: its outputs are where the funds went, so
    /// they are checked like any other (an output to an exchange is an endpoint at hop 0).
    whole_tx_seed: bool,
    /// Branches under the minimum, for the report's list of the largest.
    small: Vec<SmallBranch>,
    /// Forward from a chosen output or payment: its address. Funds coming back to it later
    /// (change to itself) do not make it an endpoint either.
    start_addresses: HashSet<Address>,
}

/// A service named through labels on addresses of the same wallet.
struct NamedService {
    label: Label,
    confidence: Confidence,
    evidence: Vec<String>,
}

/// Branches cut by the budget reported one per coin; past this, one per transaction.
pub const MAX_BUDGET_LEADS: u32 = 200;

/// Address lookups allowed per transaction of the budget (`max_txs`).
pub const ADDRESS_CHECKS_PER_TX: u32 = 3;
/// A payout is "newly mined coins" at High only when the sampled (coinbase) inputs hold at
/// least this share of its input value; otherwise Medium.
pub const MINED_HIGH_COVERAGE_PCT: u64 = 50;

/// A consolidation paying a multiple of this (0.01 BTC) plus change pays a chosen amount:
/// a service sweeping deposits moves everything, less the fee.
pub const CHOSEN_AMOUNT_UNIT: u64 = 1_000_000;
/// Peel-chain steps along the change are followed outside the transaction budget, up to
/// this many per trace: a long chain must not use the budget meant for the payments that
/// peel off it (the cash-out points).
pub const MAX_CHAIN_TXS: u32 = 250;
/// With a chosen amount, at least this many of the sampled inputs funded by one address
/// (and at least 60% of them) mean one owner regathering coins it spread out: followed.
pub const REGATHER_MIN_FUNDED: usize = 3;

/// A non-coinbase transaction whose outputs exceed its inputs: the data is wrong.
fn inconsistent(tx: &UtxoTx) -> bool {
    !tx.is_coinbase() && tx.total_out() > tx.total_in()
}

/// Why a branch stops after a data source error: the user's Stop, or a data error.
fn stop_reason(e: &ProviderError, what: &str) -> StopReason {
    match e {
        ProviderError::Cancelled => StopReason::Stopped,
        e if what.is_empty() => StopReason::Error(e.to_string()),
        e => StopReason::Error(format!("{what}: {e}")),
    }
}

/// A sanctions-list entry for a person ("SDN uid …; Individual; …" in the OFAC pack): a
/// perpetrator's own wallet, followed through like other perpetrators' wallets (and listed
/// as a labelled address passed through), not an endpoint. Sanctioned entities (exchanges,
/// mixers, markets) still stop the trace.
pub(crate) fn sanctioned_individual(label: &Label) -> bool {
    label.category == EntityCategory::Sanctioned
        && label
            .note
            .as_deref()
            .is_some_and(|n| n.split(';').any(|p| p.trim() == "Individual"))
}

pub(crate) fn label_title(label: &Label) -> String {
    if label.entity.is_empty() {
        label.category.as_str().to_string()
    } else {
        format!("{} ({})", label.entity, label.category.as_str())
    }
}

pub(crate) fn label_evidence(label: &Label) -> String {
    match &label.claim {
        Claim::Attribution {
            source, url, as_of, ..
        } => format!(
            "labelled {} by {source}{}{}",
            label.entity,
            as_of
                .as_deref()
                .map(|d| format!(" (as of {d})"))
                .unwrap_or_default(),
            url.as_deref().map(|u| format!(": {u}")).unwrap_or_default()
        ),
        _ => format!("labelled {}", label.entity),
    }
}

fn block_time(tx: &UtxoTx) -> Option<u64> {
    tx.block.as_ref().map(|b| b.time)
}

/// Work queue: the entry with the largest amount first (ties: lowest key, for
/// determinism). An entry whose amount grew is queued again; outdated heap entries are
/// skipped. (A scan of every entry per pop made large traces quadratic.)
struct Queue<T> {
    items: HashMap<String, T>,
    heap: BinaryHeap<(u64, Reverse<String>)>,
    amount: fn(&T) -> u64,
}

impl<T> Queue<T> {
    fn new(amount: fn(&T) -> u64) -> Self {
        Queue {
            items: HashMap::new(),
            heap: BinaryHeap::new(),
            amount,
        }
    }

    fn len(&self) -> usize {
        self.items.len()
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut T> {
        self.items.get_mut(key)
    }

    fn insert(&mut self, key: String, v: T) {
        self.heap.push(((self.amount)(&v), Reverse(key.clone())));
        self.items.insert(key, v);
    }

    /// After an entry's amount changed.
    fn requeue(&mut self, key: &str) {
        if let Some(v) = self.items.get(key) {
            self.heap.push(((self.amount)(v), Reverse(key.to_string())));
        }
    }

    fn pop(&mut self) -> Option<T> {
        while let Some((a, Reverse(k))) = self.heap.pop() {
            if self.items.get(&k).is_some_and(|v| (self.amount)(v) == a) {
                return self.items.remove(&k);
            }
        }
        None
    }
}

impl<'a> Tracer<'a> {
    async fn tx(&mut self, txid: &str) -> Result<UtxoTx, ProviderError> {
        if let Some(tx) = self.txs.get(txid) {
            return Ok(tx.clone());
        }
        let tx = self.provider.tx(txid).await?;
        self.stats.txs_examined += 1;
        self.txs.insert(txid.to_string(), tx.clone());
        Ok(tx)
    }

    /// A transaction fetched only to look at (e.g. the age of a consolidation's inputs). It
    /// does not use the trace's transaction budget, which is for following funds; it has
    /// its own allowance of the same size.
    async fn sample_tx(&mut self, txid: &str) -> Option<UtxoTx> {
        if let Some(t) = self.txs.get(txid).or_else(|| self.samples.get(txid)) {
            return Some(t.clone());
        }
        if self.samples.len() as u32 >= self.config.max_txs {
            self.sample_failed.get_or_insert(StopReason::Budget);
            return None;
        }
        match self.provider.tx(txid).await {
            Ok(t) => {
                self.samples.insert(txid.to_string(), t.clone());
                Some(t)
            }
            Err(e) => {
                self.sample_failed
                    .get_or_insert(stop_reason(&e, "could not check this transaction's inputs"));
                None
            }
        }
    }

    /// For a payout: sample the largest inputs' transactions. If every sampled one is a
    /// coinbase (at least two, or all inputs), returns (sampled count, block heights, share
    /// of the input value the sampled inputs hold, in percent).
    async fn mined_inputs(&mut self, tx: &UtxoTx) -> Option<(usize, Vec<String>, u64)> {
        let mut inputs: Vec<_> = tx.inputs.iter().filter(|i| i.prev_txid.is_some()).collect();
        inputs.sort_by_key(|i| std::cmp::Reverse(i.value));
        let mut prevs: Vec<String> = Vec::new();
        for i in inputs {
            let p = i.prev_txid.clone().expect("filtered");
            if !prevs.contains(&p) {
                prevs.push(p);
            }
            if prevs.len() == SAMPLE_INPUTS {
                break;
            }
        }
        let mut blocks = Vec::new();
        let mut sampled = 0;
        for p in &prevs {
            let prev = self.sample_tx(p).await?;
            sampled += 1;
            if !prev.is_coinbase() {
                return None;
            }
            if let Some(b) = &prev.block {
                blocks.push(b.height.to_string());
            }
        }
        let total: u128 = tx.inputs.iter().map(|i| i.value as u128).sum();
        let covered: u128 = tx
            .inputs
            .iter()
            .filter(|i| i.prev_txid.as_ref().is_some_and(|p| prevs.contains(p)))
            .map(|i| i.value as u128)
            .sum();
        let pct = (covered * 100).checked_div(total).unwrap_or(0) as u64;
        (sampled >= 2 || sampled == tx.inputs.len()).then_some((sampled, blocks, pct))
    }

    fn shape_of(&mut self, tx: &UtxoTx) -> TxShape {
        self.shapes
            .entry(tx.txid.clone())
            .or_insert_with(|| classify(tx))
            .clone()
    }

    fn budget_left(&self, txid: &str) -> bool {
        self.txs.contains_key(txid) || self.budget_used() < self.config.max_txs
    }

    /// Transactions fetched under the budget (not peel-chain steps).
    fn budget_used(&self) -> u32 {
        (self.txs.len() as u32).saturating_sub(self.stats.chain_txs)
    }

    /// Whether where a coin went can be fetched outside the budget: it continues a peel chain
    /// and the chain allowance is not used up.
    fn chain_step(&self, coin: &Coin, txid: &str) -> bool {
        coin.on_chain && !self.txs.contains_key(txid) && self.stats.chain_txs < MAX_CHAIN_TXS
    }

    async fn outspend(&mut self, txid: &str, vout: u32) -> Result<OutputSpend, ProviderError> {
        if !self.spends.contains_key(txid) {
            let mut s = self.provider.outspends(txid).await?;
            // As of a block: a spend in a later block (or not yet confirmed) had not happened.
            if let Some(h) = self.config.as_of_height {
                for spend in &mut s {
                    if spend.spent && spend.block.as_ref().is_none_or(|b| b.height > h) {
                        *spend = OutputSpend {
                            spent: false,
                            spending_txid: None,
                            spending_vin: None,
                            block: None,
                        };
                    }
                }
            }
            self.spends.insert(txid.to_string(), s);
        }
        self.spends[txid]
            .get(vout as usize)
            .cloned()
            .ok_or_else(|| ProviderError::BadResponse {
                source_name: self.provider.name().to_string(),
                detail: format!("no spend record for {txid}:{vout}"),
            })
    }

    /// Endpoint check for an address: labels first, then behaviour.
    /// `endpoint_for` from what is already known (labels, address checks made earlier in
    /// this trace), without network requests.
    fn known_endpoint(&self, address: &Address) -> Option<(String, EntityCategory, Claim)> {
        if let Some(label) = self.labels.lookup(address) {
            if self.stops_at(&label) {
                return Some((label_title(&label), label.category, label.claim));
            }
            // A perpetrator's or a person's labelled wallet is followed through: its
            // activity does not make it a service (a scam address that collected hundreds
            // of victim payments looks "busy").
            if !label.category.is_endpoint() || sanctioned_individual(&label) {
                return None;
            }
        }
        let hint = self
            .summaries
            .get(address)?
            .as_ref()
            .and_then(service_from_summary)
            .filter(|h| h.confidence >= self.config.stop_confidence)?;
        Some((
            "Likely service (busy wallet)".into(),
            hint.category,
            Claim::Inference {
                heuristic: "service.busy_address".into(),
                confidence: hint.confidence,
                evidence: hint.evidence,
            },
        ))
    }

    /// `Err`: the address could not be checked (or the trace was stopped); the branch is then
    /// "not followed", never silently treated as a plain address.
    async fn endpoint_for(
        &mut self,
        address: &Address,
    ) -> Result<Option<(String, EntityCategory, Claim)>, StopReason> {
        if let Some(label) = self.labels.lookup(address) {
            if self.stops_at(&label) {
                return Ok(Some((label_title(&label), label.category, label.claim)));
            }
            // Followed through whatever its activity (see `known_endpoint`).
            let follow = !label.category.is_endpoint() || sanctioned_individual(&label);
            self.saw_label(label);
            if follow {
                return Ok(None);
            }
        }
        if !self.config.check_addresses {
            return Ok(None);
        }
        if let Some(e) = self.failed_checks.get(address) {
            return Err(e.clone());
        }
        if !self.summaries.contains_key(address) {
            // Address checks have their own budget: a trace through huge fan-outs must not
            // turn into tens of thousands of lookups. Past it, only what is known is used.
            if self.stats.addresses_checked >= self.check_budget() {
                self.stats.address_checks_skipped += 1;
                return Ok(self.known_endpoint(address));
            }
            self.stats.addresses_checked += 1;
            match self.provider.address_activity(address).await {
                Ok(s) => {
                    self.summaries.insert(address.clone(), Some(s));
                }
                Err(e) => {
                    let stop = stop_reason(&e, "address check failed");
                    if !matches!(stop, StopReason::Stopped) {
                        self.stats.address_checks_failed += 1;
                    }
                    self.failed_checks.insert(address.clone(), stop.clone());
                    return Err(stop);
                }
            }
        }
        let Some(hint) = self.summaries[address]
            .as_ref()
            .and_then(service_from_summary)
            .filter(|h| h.confidence >= self.config.stop_confidence)
        else {
            return Ok(None);
        };
        Ok(Some((
            "Likely service (busy wallet)".into(),
            hint.category,
            Claim::Inference {
                heuristic: "service.busy_address".into(),
                confidence: hint.confidence,
                evidence: hint.evidence,
            },
        )))
    }

    /// For a consolidation, sample the largest inputs' ages. Mostly long-dormant inputs mean
    /// an owner gathering old coins, not a service sweeping fresh deposits.
    async fn consolidation_dormancy(&mut self, tx: &UtxoTx) -> Option<Dormancy> {
        let spend_time = tx.block.as_ref()?.time;
        let mut inputs: Vec<_> = tx.inputs.iter().filter(|i| i.prev_txid.is_some()).collect();
        inputs.sort_by_key(|i| std::cmp::Reverse(i.value));
        let mut prevs: Vec<String> = Vec::new();
        for i in inputs {
            let p = i.prev_txid.clone().expect("filtered");
            if !prevs.contains(&p) {
                prevs.push(p);
            }
            if prevs.len() == SAMPLE_INPUTS {
                break;
            }
        }
        let mut created = Vec::new();
        for p in prevs {
            if let Some(prev) = self.sample_tx(&p).await
                && let Some(b) = prev.block
            {
                created.push(b.time);
            }
        }
        dormancy(spend_time, &created)
    }

    /// Whether a consolidation merges coins fresh out of CoinJoins: most inputs use standard
    /// CoinJoin amounts and most sampled inputs were created by CoinJoin transactions.
    /// Returns (standard inputs, sampled inputs from CoinJoins, inputs sampled).
    async fn postmix_evidence(&mut self, tx: &UtxoTx) -> Option<(usize, usize, usize)> {
        let standard = tx
            .inputs
            .iter()
            .filter(|i| is_standard_denomination(i.value))
            .count();
        if tx.inputs.len() < 5 || standard * 10 < tx.inputs.len() * 8 {
            return None;
        }
        let mut inputs: Vec<_> = tx.inputs.iter().filter(|i| i.prev_txid.is_some()).collect();
        inputs.sort_by_key(|i| std::cmp::Reverse(i.value));
        let mut prevs: Vec<String> = Vec::new();
        for i in inputs {
            let p = i.prev_txid.clone().expect("filtered");
            if !prevs.contains(&p) {
                prevs.push(p);
            }
            if prevs.len() == SAMPLE_INPUTS {
                break;
            }
        }
        let mut sampled = 0;
        let mut from_coinjoins = 0;
        for p in prevs {
            if let Some(prev) = self.sample_tx(&p).await {
                sampled += 1;
                if matches!(classify(&prev), TxShape::CoinJoin(_)) {
                    from_coinjoins += 1;
                }
            }
        }
        (sampled >= 2 && from_coinjoins * 10 >= sampled * 6).then_some((
            standard,
            from_coinjoins,
            sampled,
        ))
    }

    /// The service confidence of a transaction shape, unless it is a consolidation of
    /// long-dormant coins. Returns the confidence (if it still counts as a service) and a
    /// note explaining a downgrade.
    async fn service_shape(
        &mut self,
        tx: &UtxoTx,
        shape: &TxShape,
    ) -> (Option<Confidence>, Option<String>) {
        let Some(conf) = shape
            .service_confidence()
            .filter(|c| *c >= self.config.stop_confidence)
        else {
            return (None, None);
        };
        // Coins straight out of CoinJoins (standard amounts, created by CoinJoin rounds)
        // swept together: one user merging their mixed coins, where the trail continues,
        // not a service sweeping deposits. Round amounts alone are not enough: ordinary
        // deposits are often round too.
        if matches!(shape, TxShape::Consolidation { .. })
            && let Some((standard, from_coinjoins, sampled)) = self.postmix_evidence(tx).await
        {
            return (
                None,
                Some(format!(
                    "{}; {standard} of {} inputs are standard CoinJoin amounts and {from_coinjoins} of {sampled} sampled inputs came out of CoinJoins: treated as one user merging mixed coins, not a service",
                    shape.describe(),
                    tx.inputs.len()
                )),
            );
        }
        if matches!(shape, TxShape::Consolidation { .. })
            && let Some(d) = self.consolidation_dormancy(tx).await
            && d.mostly_dormant()
        {
            return (
                None,
                Some(format!(
                    "{}; {}: treated as the owner consolidating old coins, not a service sweep",
                    shape.describe(),
                    d.describe()
                )),
            );
        }
        if matches!(shape, TxShape::Consolidation { .. })
            && let Some(note) = self.regathered(tx, shape).await
        {
            return (None, Some(note));
        }
        (Some(conf), None)
    }

    /// Perpetrators' or persons' labelled addresses among the inputs: the strongest such
    /// label, how many distinct input addresses carry one, and how many there are. When they
    /// are at least half, the transaction is that wallet's own (a sweep of victims'
    /// payments, say), not a service; a few among many are customers' deposits at a service
    /// (OFAC lists persons' exchange deposit addresses too).
    fn perpetrator_inputs(&self, tx: &UtxoTx) -> Option<(Label, usize, usize)> {
        let addrs = tx.input_addresses();
        let labelled: Vec<Label> = addrs
            .iter()
            .filter_map(|a| self.labels.lookup(a))
            .filter(|l| {
                (!l.category.is_endpoint() || sanctioned_individual(l))
                    && l.claim.confidence() >= self.config.stop_confidence
            })
            .collect();
        let n = labelled.len();
        let best = labelled.into_iter().max_by_key(|l| l.claim.confidence())?;
        Some((best, n, addrs.len()))
    }

    /// One owner regathering coins it spread out (seen in the 2018 Lazarus laundering: 79
    /// addresses, each funded by one withdrawal from the same wallet, paying exactly
    /// 3,800 BTC plus change): a consolidation paying a chosen amount with change whose
    /// sampled inputs were mostly funded by one address. Returns the note.
    async fn regathered(&mut self, tx: &UtxoTx, shape: &TxShape) -> Option<String> {
        let outputs: Vec<_> = tx
            .outputs
            .iter()
            .filter(|o| o.script_type.is_spendable())
            .collect();
        if outputs.len() != 2 {
            return None;
        }
        let round: Vec<_> = outputs
            .iter()
            .filter(|o| o.value > 0 && o.value % CHOSEN_AMOUNT_UNIT == 0)
            .collect();
        let [paid] = round.as_slice() else {
            return None;
        };
        let own: HashSet<&Address> = tx.input_addresses().into_iter().collect();
        let mut inputs: Vec<_> = tx.inputs.iter().filter(|i| i.prev_txid.is_some()).collect();
        inputs.sort_by_key(|i| std::cmp::Reverse(i.value));
        let mut prevs: Vec<String> = Vec::new();
        for i in inputs {
            let p = i.prev_txid.clone().expect("filtered");
            if !prevs.contains(&p) {
                prevs.push(p);
            }
            if prevs.len() == SAMPLE_INPUTS {
                break;
            }
        }
        let mut funders: HashMap<Address, usize> = HashMap::new();
        let mut sampled = 0;
        for p in &prevs {
            let prev = self.sample_tx(p).await?;
            sampled += 1;
            for a in prev.input_addresses() {
                if !own.contains(a) {
                    *funders.entry(a.clone()).or_default() += 1;
                }
            }
        }
        let (funder, n) = funders
            .into_iter()
            .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))?;
        if n < REGATHER_MIN_FUNDED || n * 10 < sampled * 6 {
            return None;
        }
        let amount = ct_core::Amount::new(paid.value as u128, 8);
        Some(format!(
            "{}; it pays a chosen amount ({amount} BTC) plus change, and {n} of {sampled} sampled inputs were funded by one address ({funder}): likely one owner gathering coins it had spread out, not a service sweeping deposits (a sweep moves everything, less the fee); followed. If it is a service paying out, the {amount} BTC went to its customer",
            shape.describe()
        ))
    }

    /// Whether a transaction is a service, decided once for all its traced inputs. Exempt
    /// when the trace starts there or an input is the start's own address; followed through
    /// when an input is a labelled perpetrator's. `Err`: a sample lookup failed.
    async fn verdict(
        &mut self,
        tx: &UtxoTx,
        shape: &TxShape,
        start: bool,
    ) -> Result<(Option<Confidence>, Option<String>), StopReason> {
        if let Some(v) = self.verdicts.get(&tx.txid) {
            return Ok(v.clone());
        }
        let start = start
            || tx.inputs.iter().any(|i| {
                i.address
                    .as_ref()
                    .is_some_and(|a| self.start_addresses.contains(a))
            });
        let labelled = self.perpetrator_inputs(tx);
        // A person's listed address swept with 20 or more others (a few among many): their
        // account at a service, even below the usual 50 addresses.
        let raised;
        let shape = match (shape, &labelled) {
            (
                TxShape::Consolidation {
                    distinct_inputs,
                    confidence: Confidence::Low,
                    recipients,
                },
                Some((l, n, d)),
            ) if !start && sanctioned_individual(l) && n * 2 < *d => {
                raised = TxShape::Consolidation {
                    distinct_inputs: *distinct_inputs,
                    confidence: Confidence::Medium,
                    recipients: *recipients,
                };
                &raised
            }
            _ => shape,
        };
        self.sample_failed = None;
        let mut v = at_start(start, self.service_shape(tx, shape).await, shape);
        if let Some(stop) = self.sample_failed.take() {
            return Err(stop);
        }
        if v.0.is_some()
            && let Some((l, n, d)) = labelled
            && n * 2 >= d
        {
            v = (
                None,
                Some(format!(
                    "{}: {n} of its {d} input addresses are labelled {} ({}), so this is that wallet's own transaction, not a service; followed",
                    shape.describe(),
                    l.entity,
                    l.category.as_str()
                )),
            );
            self.saw_label(l);
        }
        self.verdicts.insert(tx.txid.clone(), v.clone());
        Ok(v)
    }

    /// Address lookups allowed in one trace: a few per transaction fetched.
    fn check_budget(&self) -> u32 {
        self.config
            .max_txs
            .saturating_mul(ADDRESS_CHECKS_PER_TX)
            .max(50)
    }

    /// The coin the user chose to trace from (not every output of a whole-transaction seed).
    fn is_start(&self, hop: u32) -> bool {
        hop == 0 && !self.whole_tx_seed
    }

    /// Forward: a coin at the start (or back at the start address) is never an endpoint and
    /// its sweep is not a service stop: the user chose to trace from there.
    fn exempt(&self, coin: &Coin) -> bool {
        self.is_start(coin.hop)
            || coin
                .address
                .as_ref()
                .is_some_and(|a| self.start_addresses.contains(a))
    }

    fn stops_at(&self, label: &Label) -> bool {
        label.category.is_endpoint()
            && !sanctioned_individual(label)
            && label.claim.confidence() >= self.config.stop_confidence
    }

    fn saw_label(&mut self, label: Label) {
        if !self.labels_seen.iter().any(|l| l.address == label.address) {
            self.labels_seen.push(LabelSeen {
                address: label.address,
                entity: label.entity,
                category: label.category,
                claim: label.claim,
            });
        }
    }

    /// Name the wallet behind a service-shaped transaction from labels on its inputs (all
    /// inputs of a non-CoinJoin transaction belong to one wallet) or, for consolidations,
    /// on the address that received the swept funds (weaker: capped at Medium).
    fn name_service(&self, tx: &UtxoTx, check_outputs: bool) -> Option<NamedService> {
        let best_input = tx
            .input_addresses()
            .into_iter()
            .filter_map(|a| self.labels.lookup(a))
            .filter(|l| self.stops_at(l))
            .max_by_key(|l| l.claim.confidence());
        if let Some(label) = best_input {
            let confidence = label.claim.confidence();
            let evidence = vec![
                format!(
                    "{} was spent together with the traced funds in this transaction",
                    label.address
                ),
                label_evidence(&label),
                "inputs spent together (outside CoinJoins) belong to one wallet".into(),
            ];
            return Some(NamedService {
                label,
                confidence,
                evidence,
            });
        }
        if !check_outputs {
            return None;
        }
        let label = tx
            .outputs
            .iter()
            .filter_map(|o| o.address.as_ref())
            .filter_map(|a| self.labels.lookup(a))
            .filter(|l| self.stops_at(l))
            .max_by_key(|l| l.claim.confidence())?;
        let confidence = label.claim.confidence().min(Confidence::Medium);
        let evidence = vec![
            format!("the swept funds went to {}", label.address),
            label_evidence(&label),
        ];
        Some(NamedService {
            label,
            confidence,
            evidence,
        })
    }

    /// For a CoinJoin, a labelled mixer address among its inputs or outputs (e.g. a
    /// coordinator fee address) names the mixer.
    fn name_mixer(&self, tx: &UtxoTx) -> Option<Label> {
        tx.inputs
            .iter()
            .filter_map(|i| i.address.as_ref())
            .chain(tx.outputs.iter().filter_map(|o| o.address.as_ref()))
            .filter_map(|a| self.labels.lookup(a))
            .find(|l| l.category == EntityCategory::Mixer && self.stops_at(l))
    }

    #[allow(clippy::too_many_arguments)]
    fn add_lead(
        &mut self,
        kind: LeadKind,
        title: String,
        category: Option<EntityCategory>,
        address: Option<Address>,
        txid: Option<String>,
        vout: Option<u32>,
        amount: u64,
        time: Option<u64>,
        hops: u32,
        claim: Claim,
        path: &[String],
    ) {
        let tag = match &kind {
            LeadKind::Endpoint => "endpoint".to_string(),
            LeadKind::AtRest => "at_rest".to_string(),
            LeadKind::Mined => "mined".to_string(),
            LeadKind::Burned => "burned".to_string(),
            LeadKind::Unexplored { stop } => format!("unexplored:{stop:?}"),
        };
        let place = match (&address, &txid) {
            (Some(a), _) => a.to_string(),
            (None, Some(t)) => t.clone(),
            (None, None) => String::new(),
        };
        // Branches not followed and funds at rest stay one lead per coin, so each can be
        // picked up (or frozen) exactly.
        let coin = match (&kind, &txid, vout) {
            (LeadKind::Unexplored { .. } | LeadKind::AtRest, Some(t), Some(v)) => {
                format!("{t}:{v}")
            }
            _ => String::new(),
        };
        let key = format!("{tag}|{place}|{title}|{coin}");
        let mixed_in = self.mixed_in.clone();
        if let Some(&i) = self.lead_index.get(&key) {
            let lead = &mut self.leads[i];
            if lead.mixed_in.is_none() && mixed_in.is_some() {
                lead.mixed_in = mixed_in.clone();
                lead.claim = allocation_claim(lead.claim.clone(), mixed_in.as_deref());
                lead.confidence = lead.confidence.min(lead.claim.confidence());
            }
            lead.amount += amount;
            // Hops, path and transaction always describe the same (shortest) route; every
            // transfer into the lead is in the flows.
            if hops < lead.hops {
                lead.hops = hops;
                lead.path = path.to_vec();
                if txid.is_some() {
                    lead.txid = txid;
                }
                lead.via = self.via.clone();
            }
            lead.first_time = match (lead.first_time, time) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            return;
        }
        let claim = allocation_claim(claim, mixed_in.as_deref());
        self.lead_index.insert(key, self.leads.len());
        self.leads.push(Lead {
            kind,
            title,
            category,
            address,
            via: self.via.clone(),
            txid,
            vout,
            mixed_in,
            amount,
            first_time: time,
            hops,
            // Paths are on-chain facts under the allocation rule, so the lead's confidence
            // is its own claim's.
            confidence: claim.confidence(),
            claim,
            path: path.to_vec(),
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn unexplored(
        &mut self,
        stop: StopReason,
        address: Option<Address>,
        txid: &str,
        vout: Option<u32>,
        amount: u64,
        time: Option<u64>,
        hop: u32,
        path: &[String],
    ) {
        let title = match &stop {
            StopReason::HopLimit => "Not followed: hop limit reached".to_string(),
            StopReason::Budget => "Not followed: transaction budget used up".to_string(),
            StopReason::Error(e) => format!("Not followed: data error ({e})"),
            StopReason::Stopped => "Not followed: trace stopped by you".to_string(),
        };
        // Past many branches cut by the budget, they are reported per transaction (thousands
        // of one-coin leads help no one); the coins are still in the flows.
        let (address, vout) = if stop == StopReason::Budget {
            self.stats.budget_exhausted = true;
            self.budget_branches += 1;
            if self.budget_branches > MAX_BUDGET_LEADS {
                (None, None)
            } else {
                (address, vout)
            }
        } else {
            (address, vout)
        };
        self.add_lead(
            LeadKind::Unexplored { stop },
            title,
            None,
            address,
            Some(txid.to_string()),
            vout,
            amount,
            time,
            hop,
            Claim::Fact,
            path,
        );
    }

    async fn forward(
        &mut self,
        seeds: Vec<Coin>,
        min_amount: u64,
        progress: &mut (dyn FnMut(Progress) + Send),
    ) {
        let mut pending: Queue<Coin> = Queue::new(|c| c.amount);
        // Fewest hops seen for each coin, with that route: a coin reached again by a longer
        // route keeps its shortest one (hops and path always agree).
        let mut best: HashMap<String, (u32, u32, Vec<String>)> = HashMap::new();
        let push = |pending: &mut Queue<Coin>,
                    best: &mut HashMap<String, (u32, u32, Vec<String>)>,
                    mut c: Coin| {
            let key = format!("{}:{}", c.txid, c.vout);
            match best.get(&key) {
                Some((h, d, p)) if *h <= c.hop => {
                    c.hop = *h;
                    c.depth = *d;
                    c.path = p.clone();
                }
                _ => {
                    best.insert(key.clone(), (c.hop, c.depth, c.path.clone()));
                }
            }
            match pending.get_mut(&key) {
                Some(e) => {
                    e.amount += c.amount;
                    if e.mixed_at.is_none() {
                        e.mixed_at = c.mixed_at.clone();
                    }
                    if c.hop < e.hop {
                        e.hop = c.hop;
                        e.depth = c.depth;
                        e.path = c.path;
                    }
                    pending.requeue(&key);
                }
                None => {
                    pending.insert(key, c);
                }
            }
        };
        for c in seeds {
            push(&mut pending, &mut best, c);
        }

        let mut deferred: Vec<Coin> = Vec::new();
        // Coins already followed. A transaction with several traced inputs is processed once
        // per input, so a coin can be reached again after it was followed: the later part
        // goes the same way, whatever its size (it is not a separate small branch).
        let mut followed: HashSet<String> = HashSet::new();
        loop {
            while let Some(coin) = pending.pop() {
                self.via = coin.address.clone();
                self.mixed_in = coin.mixed_at.clone();
                progress(Progress {
                    txs_examined: self.stats.txs_examined,
                    pending: pending.len(),
                    leads: self.leads.len(),
                });
                let coin_key = format!("{}:{}", coin.txid, coin.vout);
                if coin.amount < min_amount && !followed.contains(&coin_key) {
                    // A small amount reaching an address already known as an endpoint still
                    // belongs to it (e.g. a test payment before the main deposit). Only what is
                    // already known is used: no extra lookups for small amounts.
                    if !self.exempt(&coin)
                        && let Some(addr) = coin.address.clone()
                        && let Some((title, category, claim)) = self.known_endpoint(&addr)
                    {
                        self.add_lead(
                            LeadKind::Endpoint,
                            title,
                            Some(category),
                            Some(addr),
                            Some(coin.txid.clone()),
                            None,
                            coin.amount,
                            coin.time,
                            coin.hop,
                            claim,
                            &coin.path,
                        );
                        continue;
                    }
                    self.stats.below_threshold += coin.amount;
                    self.small.push(SmallBranch {
                        txid: coin.txid.clone(),
                        vout: Some(coin.vout),
                        address: coin.address.clone(),
                        amount: coin.amount,
                        hop: coin.hop,
                        mixed_in: coin.mixed_at.clone(),
                    });
                    continue;
                }
                followed.insert(coin_key);
                // Budget used up: no more requests for this coin unless where it went is
                // already known; labels and earlier checks still apply. A coin at the hop
                // limit is not followed either way: it is reported as that, not as budget.
                if self.budget_used() >= self.config.max_txs
                    && coin.depth < self.config.max_hops
                    && !(coin.on_chain && self.stats.chain_txs < MAX_CHAIN_TXS)
                {
                    let known = self
                        .spends
                        .get(&coin.txid)
                        .and_then(|s| s.get(coin.vout as usize))
                        .is_some_and(|s| {
                            !s.spent
                                || s.spending_txid
                                    .as_ref()
                                    .is_some_and(|t| self.txs.contains_key(t))
                        });
                    if !known {
                        if !self.exempt(&coin)
                            && let Some(addr) = coin.address.clone()
                            && let Some((title, category, claim)) = self.known_endpoint(&addr)
                        {
                            self.add_lead(
                                LeadKind::Endpoint,
                                title,
                                Some(category),
                                Some(addr),
                                Some(coin.txid.clone()),
                                None,
                                coin.amount,
                                coin.time,
                                coin.hop,
                                claim,
                                &coin.path,
                            );
                        } else {
                            self.unexplored(
                                StopReason::Budget,
                                coin.address.clone(),
                                &coin.txid,
                                Some(coin.vout),
                                coin.amount,
                                coin.time,
                                coin.hop,
                                &coin.path,
                            );
                        }
                        continue;
                    }
                }
                // Endpoint at the address holding the coin (not for the seed itself: the user
                // chose to trace from there).
                if !self.exempt(&coin)
                    && let Some(addr) = coin.address.clone()
                {
                    match self.endpoint_for(&addr).await {
                        Ok(Some((title, category, claim))) => {
                            self.add_lead(
                                LeadKind::Endpoint,
                                title,
                                Some(category),
                                Some(addr),
                                Some(coin.txid.clone()),
                                None,
                                coin.amount,
                                coin.time,
                                coin.hop,
                                claim,
                                &coin.path,
                            );
                            continue;
                        }
                        Ok(None) => {}
                        Err(stop) => {
                            self.unexplored(
                                stop,
                                coin.address.clone(),
                                &coin.txid,
                                Some(coin.vout),
                                coin.amount,
                                coin.time,
                                coin.hop,
                                &coin.path,
                            );
                            continue;
                        }
                    }
                }
                let spend = match self.outspend(&coin.txid, coin.vout).await {
                    Ok(s) => s,
                    Err(e) => {
                        self.unexplored(
                            stop_reason(&e, ""),
                            coin.address.clone(),
                            &coin.txid,
                            Some(coin.vout),
                            coin.amount,
                            coin.time,
                            coin.hop,
                            &coin.path,
                        );
                        continue;
                    }
                };
                if spend.spent && spend.spending_txid.is_none() {
                    // Spent, but the source did not say by what: not "at rest".
                    self.unexplored(
                        StopReason::Error(
                            "the data source reports this coin spent without the spending transaction"
                                .into(),
                        ),
                        coin.address.clone(),
                        &coin.txid,
                        Some(coin.vout),
                        coin.amount,
                        coin.time,
                        coin.hop,
                        &coin.path,
                    );
                    continue;
                }
                let Some(spending_txid) = spend.spending_txid.clone().filter(|_| spend.spent)
                else {
                    // Unconfirmed: the transaction can still be replaced or dropped.
                    let (title, claim) = if coin.time.is_none() {
                        (
                            "Funds at rest (unconfirmed)",
                            Claim::Inference {
                                heuristic: "unconfirmed".into(),
                                confidence: Confidence::Medium,
                                evidence: vec![format!(
                                    "transaction {} is not confirmed yet: it can still be replaced or dropped, so the funds may not end up here",
                                    coin.txid
                                )],
                            },
                        )
                    } else {
                        ("Funds at rest (unspent)", Claim::Fact)
                    };
                    let title = match self.config.as_of_height {
                        Some(h) => format!("Funds at rest (unspent as of block {h})"),
                        None => title.to_string(),
                    };
                    self.add_lead(
                        LeadKind::AtRest,
                        title,
                        None,
                        coin.address.clone(),
                        Some(coin.txid.clone()),
                        Some(coin.vout),
                        coin.amount,
                        coin.time,
                        coin.hop,
                        claim,
                        &coin.path,
                    );
                    continue;
                };
                if coin.depth >= self.config.max_hops {
                    // Decided at the end: a shorter route to this coin may still turn up.
                    deferred.push(coin);
                    continue;
                }
                let chain_step = self.chain_step(&coin, &spending_txid);
                if !chain_step && !self.budget_left(&spending_txid) {
                    self.unexplored(
                        StopReason::Budget,
                        coin.address.clone(),
                        &coin.txid,
                        Some(coin.vout),
                        coin.amount,
                        coin.time,
                        coin.hop,
                        &coin.path,
                    );
                    continue;
                }
                let stx = match self.tx(&spending_txid).await {
                    Ok(t) if chain_step => {
                        self.stats.chain_txs += 1;
                        t
                    }
                    Ok(t) => t,
                    Err(e) => {
                        self.unexplored(
                            stop_reason(&e, ""),
                            coin.address.clone(),
                            &coin.txid,
                            Some(coin.vout),
                            coin.amount,
                            coin.time,
                            coin.hop,
                            &coin.path,
                        );
                        continue;
                    }
                };
                let mut path = coin.path.clone();
                path.push(stx.txid.clone());
                let time = block_time(&stx);
                let hop = coin.hop + 1;

                // Data that cannot be right (paying out more than came in) is a data error,
                // never allocated (the arithmetic would wrap).
                if inconsistent(&stx) {
                    self.unexplored(
                        StopReason::Error(format!(
                            "transaction {} pays out more than its inputs: inconsistent data",
                            stx.txid
                        )),
                        coin.address.clone(),
                        &coin.txid,
                        Some(coin.vout),
                        coin.amount,
                        coin.time,
                        coin.hop,
                        &coin.path,
                    );
                    continue;
                }
                let shape = self.shape_of(&stx);
                if let TxShape::CoinJoin(info) = &shape {
                    let mut evidence = info.evidence.clone();
                    let title = match self.name_mixer(&stx) {
                        Some(l) => {
                            evidence.push(format!(
                                "{} in this transaction: {}",
                                l.address,
                                label_evidence(&l)
                            ));
                            format!("Likely mixed in {}: {}", l.entity, info.kind.label())
                        }
                        None => format!("Likely mixed in {}", info.kind.label()),
                    };
                    // This input's change, if the amounts identify it (JoinMarket-style
                    // rounds), leaves the CoinJoin unmixed and is followed; only the rest
                    // entered the mix.
                    let pair = stx
                        .inputs
                        .iter()
                        .position(|i| {
                            i.prev_txid.as_deref() == Some(coin.txid.as_str())
                                && i.prev_vout == coin.vout
                        })
                        .and_then(|k| change_pairs(&stx, info).into_iter().find(|p| p.input == k));
                    let mut mixed = coin.amount;
                    if let Some(p) = pair
                        && let Some(out) = stx.outputs.iter().find(|o| o.index == p.output)
                    {
                        let v = stx.inputs[p.input].value.max(1) as u128;
                        let change = (coin.amount as u128 * out.value as u128 / v) as u64;
                        mixed = coin.amount - change;
                        evidence.push(format!(
                            "this input's change, output {} ({} sats = input − {} sats mixed {} {} sats fee), was matched by amount and followed",
                            out.index,
                            out.value,
                            info.equal_value,
                            if p.delta >= 0 { "+" } else { "−" },
                            p.delta.unsigned_abs()
                        ));
                        // The change amount is arithmetic, but identifying it is an inference:
                        // from here on amounts are not on-chain facts.
                        let after = coin.mixed_at.clone().or_else(|| Some(stx.txid.clone()));
                        self.flows.push(Flow {
                            txid: stx.txid.clone(),
                            hop,
                            time,
                            from: coin.address.clone(),
                            to: out.address.clone(),
                            from_coin: Some(format!("{}:{}", coin.txid, coin.vout)),
                            to_coin: Some(format!("{}:{}", stx.txid, out.index)),
                            amount: change,
                            role: FlowRole::Change {
                                confidence: Confidence::High,
                            },
                            peel: false,
                            note: Some(format!(
                                "change of this input in a CoinJoin, matched by amount ({})",
                                info.kind.label()
                            )),
                            mixed_in: after.clone(),
                        });
                        push(
                            &mut pending,
                            &mut best,
                            Coin {
                                txid: stx.txid.clone(),
                                vout: out.index,
                                address: out.address.clone(),
                                amount: change,
                                hop,
                                depth: coin.depth + 1,
                                on_chain: false,
                                time,
                                path: path.clone(),
                                mixed_at: after,
                            },
                        );
                    }
                    if mixed > 0 {
                        // Each coin entering the CoinJoin gets its own edge to the transaction.
                        self.flows.push(Flow {
                            txid: stx.txid.clone(),
                            hop,
                            time,
                            from: coin.address.clone(),
                            to: None,
                            from_coin: Some(format!("{}:{}", coin.txid, coin.vout)),
                            to_coin: Some(stx.txid.clone()),
                            amount: mixed,
                            role: FlowRole::Payment,
                            peel: false,
                            note: Some(shape.describe()),
                            mixed_in: self.mixed_in.clone(),
                        });
                        self.add_lead(
                            LeadKind::Endpoint,
                            title,
                            Some(EntityCategory::Mixer),
                            None,
                            Some(stx.txid.clone()),
                            None,
                            mixed,
                            time,
                            hop,
                            Claim::Inference {
                                heuristic: "coinjoin".into(),
                                confidence: info.confidence,
                                evidence,
                            },
                            &path,
                        );
                    }
                    continue;
                }
                // Not for the seed coin: the user chose to trace from there (a scammer's address
                // that sweeps many victims' payments is not a service).
                let (service, dormant_note) =
                    match self.verdict(&stx, &shape, self.exempt(&coin)).await {
                        Ok(v) => v,
                        Err(stop) => {
                            self.unexplored(
                                stop,
                                coin.address.clone(),
                                &coin.txid,
                                Some(coin.vout),
                                coin.amount,
                                coin.time,
                                coin.hop,
                                &coin.path,
                            );
                            continue;
                        }
                    };
                if let Some(conf) = service {
                    // The deposit address itself may be listed (a sanctioned person's or a
                    // perpetrator's account at the service): the lead says whose it is.
                    let holder = coin
                        .address
                        .as_ref()
                        .and_then(|a| self.labels.lookup(a))
                        .filter(|l| {
                            (!l.category.is_endpoint() || sanctioned_individual(l))
                                && l.claim.confidence() >= self.config.stop_confidence
                        });
                    let what = match &shape {
                        TxShape::Consolidation {
                            distinct_inputs, ..
                        } => format!(
                            "deposit{} swept together with {} other addresses",
                            holder
                                .as_ref()
                                .map(|l| format!(" of {}", label_title(l)))
                                .unwrap_or_default(),
                            distinct_inputs.saturating_sub(1)
                        ),
                        _ => format!("wallet paid out in a {}", shape.describe()),
                    };
                    let holder_evidence = holder.map(|l| {
                        let e = format!(
                            "the deposit address {} is listed as {}: {}",
                            l.address,
                            label_title(&l),
                            label_evidence(&l)
                        );
                        self.saw_label(l);
                        e
                    });
                    let consolidation = matches!(shape, TxShape::Consolidation { .. });
                    let (title, category, mut claim) = match self.name_service(&stx, consolidation)
                    {
                        Some(n) => {
                            let mut evidence = vec![shape.describe()];
                            evidence.extend(n.evidence);
                            (
                                format!("Likely {}: {what}", label_title(&n.label)),
                                n.label.category,
                                Claim::Inference {
                                    heuristic: "label.same_wallet".into(),
                                    // Both the shape and the label must hold.
                                    confidence: n.confidence.min(conf),
                                    evidence,
                                },
                            )
                        }
                        None => (
                            format!("Likely service: {what}"),
                            EntityCategory::UnknownService,
                            Claim::Inference {
                                heuristic: "service.tx_shape".into(),
                                confidence: conf,
                                evidence: vec![shape.describe()],
                            },
                        ),
                    };
                    if let (Some(e), Claim::Inference { evidence, .. }) =
                        (holder_evidence, &mut claim)
                    {
                        evidence.push(e);
                    }
                    self.add_lead(
                        LeadKind::Endpoint,
                        title,
                        Some(category),
                        coin.address.clone(),
                        Some(stx.txid.clone()),
                        None,
                        coin.amount,
                        time,
                        hop,
                        claim,
                        &path,
                    );
                    continue;
                }

                // Ordinary transaction: allocate pro-rata to outputs. If any input is not traced
                // funds, the outputs' traced amounts are pro-rata shares from here on.
                let total_in = stx.total_in().max(1) as u128;
                // Mixed here unless every input is a coin wholly of traced, never-mixed funds
                // (an input reached only by a small or cut share is mostly other funds).
                let mixes = stx.inputs.iter().any(|i| match &i.prev_txid {
                    Some(t) => !self.pure.contains(&format!("{t}:{}", i.prev_vout)),
                    None => true,
                });
                // A Lightning channel close pays out balances that can include off-chain
                // payments: from here on amounts are allocations, like after mixing.
                let channel = channel_close(&stx);
                let mixed_at = coin
                    .mixed_at
                    .clone()
                    .or_else(|| (mixes || channel.is_some()).then(|| stx.txid.clone()));
                self.mixed_in = mixed_at.clone();
                if mixed_at.is_none() {
                    for o in &stx.outputs {
                        self.pure.insert(format!("{}:{}", stx.txid, o.index));
                    }
                }
                let change = detect_change(&stx);
                let peel = is_peel_step(&stx, change.as_ref());
                if peel {
                    self.stats.peel_steps += 1;
                }
                let note = channel
                    .map(|c| {
                        format!(
                            "{}: the channel's balances can include payments made off-chain, so amounts after it are allocations",
                            c.describe()
                        )
                    })
                    .or(dormant_note)
                    .or_else(|| (shape != TxShape::Simple).then(|| shape.describe()));
                let mut allocated = 0u64;
                // Pro-rata shares, rounded down; the rounding remainder goes to the largest
                // output so only the fee's own rounding is lost (unmixed amounts stay exact).
                let spendable: Vec<_> = stx
                    .outputs
                    .iter()
                    .filter(|o| o.script_type.is_spendable())
                    .collect();
                let mut shares: Vec<u64> = spendable
                    .iter()
                    .map(|o| (coin.amount as u128 * o.value as u128 / total_in) as u64)
                    .collect();
                let paid: u128 = spendable.iter().map(|o| o.value as u128).sum();
                let target = (coin.amount as u128 * paid / total_in) as u64;
                if let Some(m) = (0..spendable.len()).max_by_key(|&i| spendable[i].value) {
                    shares[m] += target.saturating_sub(shares.iter().sum::<u64>());
                }
                // A Whirlpool Tx0: the premix outputs go on into mixes (one mixer lead for
                // all of them); the change and the coordinator fee are followed as usual.
                // A weaker (Medium) Tx0 reading is followed instead: if the premix outputs
                // do enter Whirlpool, the mix itself is recognised one hop later.
                let tx0 = match &shape {
                    TxShape::WhirlpoolTx0(info) if info.confidence == Confidence::High => {
                        Some(info.clone())
                    }
                    _ => None,
                };
                let mut premix = 0u64;
                for (o, share) in spendable.into_iter().zip(shares) {
                    if share == 0 {
                        continue;
                    }
                    allocated += share;
                    if tx0.as_ref().is_some_and(|i| o.value == i.premix_value) {
                        premix += share;
                        continue;
                    }
                    let role = match &change {
                        Some(c) if c.output == o.index && c.confidence.followable() => {
                            FlowRole::Change {
                                confidence: c.confidence,
                            }
                        }
                        _ => FlowRole::Payment,
                    };
                    let along_chain = matches!(role, FlowRole::Change { .. });
                    self.flows.push(Flow {
                        txid: stx.txid.clone(),
                        hop,
                        time,
                        from: coin.address.clone(),
                        to: o.address.clone(),
                        from_coin: Some(format!("{}:{}", coin.txid, coin.vout)),
                        to_coin: Some(format!("{}:{}", stx.txid, o.index)),
                        amount: share,
                        role,
                        peel,
                        note: note.clone(),
                        mixed_in: self.mixed_in.clone(),
                    });
                    push(
                        &mut pending,
                        &mut best,
                        Coin {
                            txid: stx.txid.clone(),
                            vout: o.index,
                            address: o.address.clone(),
                            amount: share,
                            hop,
                            depth: coin.depth + u32::from(!(peel && along_chain)),
                            on_chain: peel && along_chain,
                            time,
                            path: path.clone(),
                            mixed_at: mixed_at.clone(),
                        },
                    );
                }
                if let Some(info) = tx0
                    && premix > 0
                {
                    self.flows.push(Flow {
                        txid: stx.txid.clone(),
                        hop,
                        time,
                        from: coin.address.clone(),
                        to: None,
                        from_coin: Some(format!("{}:{}", coin.txid, coin.vout)),
                        to_coin: Some(stx.txid.clone()),
                        amount: premix,
                        role: FlowRole::Payment,
                        peel: false,
                        note: Some(shape.describe()),
                        mixed_in: self.mixed_in.clone(),
                    });
                    self.add_lead(
                        LeadKind::Endpoint,
                        format!(
                            "Likely entering Whirlpool: {} premix outputs ({} BTC pool)",
                            info.premix_count,
                            ct_core::Amount::new(info.pool as u128, 8)
                        ),
                        Some(EntityCategory::Mixer),
                        None,
                        Some(stx.txid.clone()),
                        None,
                        premix,
                        time,
                        hop,
                        Claim::Inference {
                            heuristic: "coinjoin.whirlpool_tx0".into(),
                            confidence: info.confidence,
                            evidence: info.evidence,
                        },
                        &path,
                    );
                }
                self.stats.fees += coin.amount - allocated;
            }
            // Coins stopped at the hop limit that were later reached by a shorter route are
            // followed by that route; the rest are "not followed".
            let mut again = false;
            for c in std::mem::take(&mut deferred) {
                let key = format!("{}:{}", c.txid, c.vout);
                if best
                    .get(&key)
                    .is_some_and(|(h, d, _)| *h < c.hop && *d < self.config.max_hops)
                {
                    push(&mut pending, &mut best, c);
                    again = true;
                } else {
                    self.via = c.address.clone();
                    self.mixed_in = c.mixed_at.clone();
                    self.unexplored(
                        StopReason::HopLimit,
                        c.address.clone(),
                        &c.txid,
                        Some(c.vout),
                        c.amount,
                        c.time,
                        c.hop,
                        &c.path,
                    );
                }
            }
            if !again {
                break;
            }
        }
    }

    /// One "not followed" lead per traced output of a source.
    fn unexplored_receivers(&mut self, stop: StopReason, src: &Source) {
        for r in &src.receivers {
            self.via = r.address.clone();
            self.unexplored(
                stop.clone(),
                r.address.clone(),
                &src.txid,
                r.vout(),
                r.amount,
                None,
                src.hop,
                &src.path,
            );
        }
    }

    /// Funds that came out of a transaction as a whole (a CoinJoin, a service payout): one
    /// edge from the transaction to each traced output it funded.
    fn flows_from_tx(
        &mut self,
        tx: &UtxoTx,
        src: &Source,
        time: Option<u64>,
        note: Option<String>,
    ) {
        for r in &src.receivers {
            if r.coin.as_deref() == Some(tx.txid.as_str()) {
                continue; // the receiver is this transaction itself
            }
            self.flows.push(Flow {
                txid: tx.txid.clone(),
                hop: src.hop,
                time,
                from: None,
                to: r.address.clone(),
                from_coin: Some(tx.txid.clone()),
                to_coin: r.coin.clone(),
                amount: r.amount,
                role: FlowRole::Source,
                peel: false,
                note: note.clone(),
                mixed_in: self.mixed_in.clone(),
            });
        }
    }

    async fn backward(
        &mut self,
        seeds: Vec<Source>,
        min_amount: u64,
        progress: &mut (dyn FnMut(Progress) + Send),
    ) {
        let mut pending: Queue<Source> = Queue::new(|s| s.amount());
        // Fewest hops seen for each transaction, with that route.
        let mut best: HashMap<String, (u32, Vec<String>)> = HashMap::new();
        let push = |pending: &mut Queue<Source>,
                    best: &mut HashMap<String, (u32, Vec<String>)>,
                    mut s: Source| {
            match best.get(&s.txid) {
                Some((h, p)) if *h <= s.hop => {
                    s.hop = *h;
                    s.path = p.clone();
                }
                _ => {
                    best.insert(s.txid.clone(), (s.hop, s.path.clone()));
                }
            }
            match pending.get_mut(&s.txid) {
                Some(e) => {
                    for r in s.receivers {
                        match e
                            .receivers
                            .iter_mut()
                            .find(|x| x.coin == r.coin && x.address == r.address)
                        {
                            Some(x) => x.amount += r.amount,
                            None => e.receivers.push(r),
                        }
                    }
                    if e.mixed_at.is_none() {
                        e.mixed_at = s.mixed_at.clone();
                    }
                    if s.hop < e.hop {
                        e.hop = s.hop;
                        e.path = s.path;
                    }
                    pending.requeue(&s.txid);
                }
                None => {
                    pending.insert(s.txid.clone(), s);
                }
            }
        };
        for s in seeds {
            push(&mut pending, &mut best, s);
        }

        let mut deferred: Vec<Source> = Vec::new();
        loop {
            while let Some(src) = pending.pop() {
                self.mixed_in = src.mixed_at.clone();
                self.via = src
                    .receivers
                    .iter()
                    .max_by_key(|r| r.amount)
                    .and_then(|r| r.address.clone());
                progress(Progress {
                    txs_examined: self.stats.txs_examined,
                    pending: pending.len(),
                    leads: self.leads.len(),
                });
                let amount = src.amount();
                if amount < min_amount {
                    self.stats.below_threshold += amount;
                    for r in &src.receivers {
                        self.small.push(SmallBranch {
                            txid: src.txid.clone(),
                            vout: r.vout(),
                            address: r.address.clone(),
                            amount: r.amount,
                            hop: src.hop,
                            mixed_in: src.mixed_at.clone(),
                        });
                    }
                    continue;
                }
                // Same limit as forward: funds are shown up to `max_hops` transactions away.
                if src.hop >= self.config.max_hops {
                    // Decided at the end: a shorter route to this transaction may still turn up.
                    deferred.push(src);
                    continue;
                }
                if !self.budget_left(&src.txid) {
                    self.unexplored_receivers(StopReason::Budget, &src);
                    continue;
                }
                let tx = match self.tx(&src.txid).await {
                    Ok(t) => t,
                    Err(e) => {
                        self.unexplored_receivers(stop_reason(&e, ""), &src);
                        continue;
                    }
                };
                let time = block_time(&tx);
                if inconsistent(&tx) {
                    self.unexplored_receivers(
                        StopReason::Error(format!(
                            "transaction {} pays out more than its inputs: inconsistent data",
                            tx.txid
                        )),
                        &src,
                    );
                    continue;
                }
                let shape = self.shape_of(&tx);
                match &shape {
                    TxShape::Coinbase => {
                        let height = tx
                            .block
                            .as_ref()
                            .map(|b| b.height.to_string())
                            .unwrap_or_default();
                        for r in &src.receivers {
                            self.via = r.address.clone();
                            self.add_lead(
                                LeadKind::Mined,
                                format!("Newly mined coins (block {height})"),
                                None,
                                r.address.clone(),
                                Some(tx.txid.clone()),
                                r.vout(),
                                r.amount,
                                time,
                                src.hop,
                                Claim::Fact,
                                &src.path,
                            );
                        }
                        continue;
                    }
                    TxShape::CoinJoin(info) => {
                        let mut evidence = info.evidence.clone();
                        let title = match self.name_mixer(&tx) {
                            Some(l) => {
                                evidence.push(format!(
                                    "{} in this transaction: {}",
                                    l.address,
                                    label_evidence(&l)
                                ));
                                format!("Likely came out of {}: {}", l.entity, info.kind.label())
                            }
                            None => format!("Likely came out of {}", info.kind.label()),
                        };
                        // A traced output that is a participant's change (matched by amount)
                        // came from that participant's input, not out of the mix: trace that
                        // input back. The rest came out of the CoinJoin.
                        let pairs = change_pairs(&tx, info);
                        let mut rest = src.clone();
                        rest.receivers.clear();
                        for r in &src.receivers {
                            let pair = r.vout().and_then(|v| pairs.iter().find(|p| p.output == v));
                            let Some((p, input)) = pair.map(|p| (p, &tx.inputs[p.input])) else {
                                rest.receivers.push(r.clone());
                                continue;
                            };
                            let Some(prev_txid) = input.prev_txid.clone() else {
                                rest.receivers.push(r.clone());
                                continue;
                            };
                            let after = src.mixed_at.clone().or_else(|| Some(tx.txid.clone()));
                            self.flows.push(Flow {
                                txid: tx.txid.clone(),
                                hop: src.hop,
                                time,
                                from: input.address.clone(),
                                to: r.address.clone(),
                                from_coin: Some(format!("{prev_txid}:{}", input.prev_vout)),
                                to_coin: r.coin.clone(),
                                amount: r.amount,
                                role: FlowRole::Source,
                                peel: false,
                                note: Some(format!(
                                    "change of this input in a CoinJoin, matched by amount (input − {} sats mixed {} {} sats fee)",
                                    info.equal_value,
                                    if p.delta >= 0 { "+" } else { "−" },
                                    p.delta.unsigned_abs()
                                )),
                                mixed_in: after.clone(),
                            });
                            let mut path = src.path.clone();
                            path.push(prev_txid.clone());
                            // The participant's input may itself be an endpoint (an exchange
                            // paying into the round): checked like any other input.
                            if let Some(addr) = input.address.clone()
                                && !self.start_addresses.contains(&addr)
                            {
                                self.via = Some(addr.clone());
                                self.mixed_in = after.clone();
                                let checked = if r.amount >= min_amount {
                                    self.endpoint_for(&addr).await
                                } else {
                                    Ok(self.known_endpoint(&addr))
                                };
                                match checked {
                                    Ok(Some((title, category, claim))) => {
                                        self.add_lead(
                                            LeadKind::Endpoint,
                                            title,
                                            Some(category),
                                            Some(addr),
                                            Some(prev_txid.clone()),
                                            None,
                                            r.amount,
                                            time,
                                            src.hop + 1,
                                            claim,
                                            &path,
                                        );
                                        continue;
                                    }
                                    Err(stop) => {
                                        self.unexplored(
                                            stop,
                                            input.address.clone(),
                                            &prev_txid,
                                            Some(input.prev_vout),
                                            r.amount,
                                            time,
                                            src.hop + 1,
                                            &path,
                                        );
                                        continue;
                                    }
                                    Ok(None) => {}
                                }
                            }
                            push(
                                &mut pending,
                                &mut best,
                                Source {
                                    txid: prev_txid.clone(),
                                    hop: src.hop + 1,
                                    receivers: vec![Receiver {
                                        address: input.address.clone(),
                                        coin: Some(format!("{prev_txid}:{}", input.prev_vout)),
                                        amount: r.amount,
                                    }],
                                    path,
                                    mixed_at: after,
                                },
                            );
                        }
                        let mixed: u64 = rest.receivers.iter().map(|r| r.amount).sum();
                        if mixed > 0 {
                            self.flows_from_tx(&tx, &rest, time, Some(shape.describe()));
                            self.add_lead(
                                LeadKind::Endpoint,
                                title,
                                Some(EntityCategory::Mixer),
                                None,
                                Some(tx.txid.clone()),
                                None,
                                mixed,
                                time,
                                src.hop,
                                Claim::Inference {
                                    heuristic: "coinjoin".into(),
                                    confidence: info.confidence,
                                    evidence,
                                },
                                &src.path,
                            );
                        }
                        continue;
                    }
                    _ => {}
                }
                // Not for the seed transaction: the user chose to trace back from there.
                // A service payout stops even at the start transaction (that is where the funds
                // came from); a consolidation at the start does not: the user traces back from its
                // output, and its inputs are where the funds came from.
                self.sample_failed = None;
                let verdict = self.service_shape(&tx, &shape).await;
                if let Some(stop) = self.sample_failed.take() {
                    self.unexplored_receivers(stop, &src);
                    continue;
                }
                let at_start_consolidation =
                    src.hop == 0 && matches!(shape, TxShape::Consolidation { .. });
                // Perpetrators' labelled addresses as at least half the inputs: their own
                // wallet (a few among many are customers of a service).
                let perpetrator = if verdict.0.is_some() && !at_start_consolidation {
                    self.perpetrator_inputs(&tx).filter(|(_, n, d)| n * 2 >= *d)
                } else {
                    None
                };
                let (service, dormant_note) = match (verdict, perpetrator) {
                    ((Some(_), note), _) if at_start_consolidation => (
                        None,
                        note.or_else(|| {
                            Some(format!(
                                "{}: followed back through its inputs because the trace starts here",
                                shape.describe()
                            ))
                        }),
                    ),
                    ((Some(_), _), Some((l, n, d))) => {
                        let note = format!(
                            "{}: {n} of its {d} input addresses are labelled {} ({}), so this is that wallet's own transaction, not a service; followed back",
                            shape.describe(),
                            l.entity,
                            l.category.as_str()
                        );
                        self.saw_label(l);
                        (None, Some(note))
                    }
                    (v, _) => v,
                };
                if let Some(conf) = service {
                    // Funds left a service wallet (withdrawal batch or swept hot wallet). The
                    // whole transaction is the service's: drawn as the transaction, not as one
                    // of its input addresses.
                    let what = format!("funds sent in a {}", shape.describe());
                    // A payout of newly mined coins is a mining pool paying its miners: the
                    // funds come from mining, not from deposits.
                    let mined = if matches!(shape, TxShape::BatchPayout { .. }) {
                        self.mined_inputs(&tx).await
                    } else {
                        None
                    };
                    let (title, category, claim) = match (mined, self.name_service(&tx, false)) {
                        (Some((sampled, blocks, pct)), named) => {
                            let mut evidence = vec![
                                shape.describe(),
                                format!(
                                    "all {sampled} sampled inputs are newly mined coins (coinbase outputs of block{} {}); they hold {pct}% of the input value",
                                    if blocks.len() == 1 { "" } else { "s" },
                                    blocks.join(", ")
                                ),
                            ];
                            // Most of the value must be seen to be mined for High.
                            let confidence = if pct >= MINED_HIGH_COVERAGE_PCT {
                                Confidence::High
                            } else {
                                evidence.push(format!(
                                    "the other {}% of the input value was not checked",
                                    100 - pct
                                ));
                                Confidence::Medium
                            };
                            let name = named.map(|x| {
                                evidence.extend(x.evidence);
                                label_title(&x.label)
                            });
                            (
                                format!(
                                    "Likely mining pool payout{}: newly mined coins",
                                    name.map(|n| format!(" ({n})")).unwrap_or_default()
                                ),
                                EntityCategory::MiningPool,
                                Claim::Inference {
                                    heuristic: "service.mining_payout".into(),
                                    confidence,
                                    evidence,
                                },
                            )
                        }
                        (None, Some(n)) => {
                            let mut evidence = vec![shape.describe()];
                            evidence.extend(n.evidence);
                            (
                                format!("Likely {}: {what}", label_title(&n.label)),
                                n.label.category,
                                Claim::Inference {
                                    heuristic: "label.same_wallet".into(),
                                    confidence: n.confidence.min(conf),
                                    evidence,
                                },
                            )
                        }
                        (None, None) => (
                            format!("Likely service: {what}"),
                            EntityCategory::UnknownService,
                            Claim::Inference {
                                heuristic: "service.tx_shape".into(),
                                confidence: conf,
                                evidence: vec![shape.describe()],
                            },
                        ),
                    };
                    self.flows_from_tx(&tx, &src, time, Some(shape.describe()));
                    self.add_lead(
                        LeadKind::Endpoint,
                        title,
                        Some(category),
                        None,
                        Some(tx.txid.clone()),
                        None,
                        amount,
                        time,
                        src.hop,
                        claim,
                        &src.path,
                    );
                    continue;
                }

                // Allocate each traced output's amount pro-rata to the inputs (remainder to the
                // largest input, so the amounts add up exactly), one edge per input and output.
                // If the inputs also paid outputs that are not traced, the inputs' shares are
                // pro-rata from here on.
                let total_in = tx.total_in().max(1) as u128;
                // Mixed here if the inputs also paid an output that is not traced (fees are not
                // other people's funds; a whole transaction traced back is all traced).
                let whole = src
                    .receivers
                    .iter()
                    .any(|r| r.coin.as_deref() == Some(tx.txid.as_str()));
                let channel = channel_close(&tx);
                let untraced_output = !whole
                    && tx
                        .outputs
                        .iter()
                        .filter(|o| o.value > 0 && o.script_type.is_spendable())
                        .any(|o| {
                            let coin = format!("{}:{}", tx.txid, o.index);
                            !src.receivers
                                .iter()
                                .any(|r| r.coin.as_deref() == Some(coin.as_str()))
                        });
                let mixed_at = src
                    .mixed_at
                    .clone()
                    .or_else(|| (untraced_output || channel.is_some()).then(|| tx.txid.clone()));
                self.mixed_in = mixed_at.clone();
                let largest = (0..tx.inputs.len()).max_by_key(|&i| tx.inputs[i].value);
                let mut per_input = vec![0u64; tx.inputs.len()];
                let note = channel
                    .map(|c| {
                        format!(
                            "{}: the channel's balances can include payments made off-chain, so amounts after it are allocations",
                            c.describe()
                        )
                    })
                    .or(dormant_note)
                    .or_else(|| (shape != TxShape::Simple).then(|| shape.describe()));
                for r in &src.receivers {
                    let mut shares: Vec<u64> = tx
                        .inputs
                        .iter()
                        .map(|i| (r.amount as u128 * i.value as u128 / total_in) as u64)
                        .collect();
                    let remainder = r.amount - shares.iter().sum::<u64>();
                    if let Some(m) = largest {
                        shares[m] += remainder;
                    }
                    for (k, input) in tx.inputs.iter().enumerate() {
                        let share = shares[k];
                        if share == 0 {
                            continue;
                        }
                        let Some(prev_txid) = &input.prev_txid else {
                            continue;
                        };
                        self.flows.push(Flow {
                            txid: tx.txid.clone(),
                            hop: src.hop,
                            time,
                            from: input.address.clone(),
                            to: r.address.clone(),
                            from_coin: Some(format!("{prev_txid}:{}", input.prev_vout)),
                            to_coin: r.coin.clone(),
                            amount: share,
                            role: FlowRole::Source,
                            peel: false,
                            note: note.clone(),
                            mixed_in: self.mixed_in.clone(),
                        });
                        per_input[k] += share;
                    }
                }
                for (k, input) in tx.inputs.iter().enumerate() {
                    let share = per_input[k];
                    if share == 0 {
                        continue;
                    }
                    let Some(prev_txid) = input.prev_txid.clone() else {
                        continue;
                    };
                    let mut path = src.path.clone();
                    path.push(prev_txid.clone());
                    self.via = input.address.clone();
                    // Small shares use only what is already known (no lookups for them).
                    let endpoint = match input.address.clone() {
                        // The start's own address (change back to it) is never an endpoint.
                        Some(addr) if self.start_addresses.contains(&addr) => None,
                        Some(addr) if share >= min_amount => match self.endpoint_for(&addr).await {
                            Ok(e) => e.map(|e| (addr, e)),
                            Err(stop) => {
                                self.unexplored(
                                    stop,
                                    input.address.clone(),
                                    &prev_txid,
                                    Some(input.prev_vout),
                                    share,
                                    time,
                                    src.hop + 1,
                                    &path,
                                );
                                continue;
                            }
                        },
                        Some(addr) => self.known_endpoint(&addr).map(|e| (addr, e)),
                        None => None,
                    };
                    if let Some((addr, (title, category, claim))) = endpoint {
                        self.add_lead(
                            LeadKind::Endpoint,
                            title,
                            Some(category),
                            Some(addr),
                            Some(prev_txid),
                            None,
                            share,
                            time,
                            src.hop + 1,
                            claim,
                            &path,
                        );
                        continue;
                    }
                    push(
                        &mut pending,
                        &mut best,
                        Source {
                            txid: prev_txid.clone(),
                            hop: src.hop + 1,
                            receivers: vec![Receiver {
                                address: input.address.clone(),
                                coin: Some(format!("{prev_txid}:{}", input.prev_vout)),
                                amount: share,
                            }],
                            path,
                            mixed_at: mixed_at.clone(),
                        },
                    );
                }
            }
            // Sources stopped at the hop limit that were later reached by a shorter route are
            // followed by that route; the rest are "not followed".
            let mut again = false;
            for src in std::mem::take(&mut deferred) {
                if best.get(&src.txid).is_some_and(|(h, _)| *h < src.hop) {
                    push(&mut pending, &mut best, src);
                    again = true;
                } else {
                    self.mixed_in = src.mixed_at.clone();
                    self.unexplored_receivers(StopReason::HopLimit, &src);
                }
            }
            if !again {
                break;
            }
        }
    }
}

/// After the traced funds were mixed with other funds, a lead's amount is a pro-rata share:
/// an allocation under the trace's rule, not an on-chain fact (`docs/TRACING.md` §5–6). An
/// on-chain fact ("funds at rest here") becomes an inference about the amount; an inference
/// keeps its confidence and gains the allocation in its evidence. Labels are unchanged (the
/// lead's `mixed_in` marks the amount).
fn allocation_claim(claim: Claim, mixed_in: Option<&str>) -> Claim {
    let Some(txid) = mixed_in else {
        return claim;
    };
    let why = format!(
        "the traced funds were mixed with other funds in transaction {txid}; from there on amounts are their pro-rata share (other allocation rules can give different amounts)"
    );
    match claim {
        Claim::Fact => Claim::Inference {
            heuristic: "allocation.pro_rata".into(),
            confidence: Confidence::Medium,
            evidence: vec![why],
        },
        Claim::Inference {
            heuristic,
            confidence,
            mut evidence,
        } => {
            if !evidence.contains(&why) {
                evidence.push(why);
            }
            Claim::Inference {
                heuristic,
                confidence,
                evidence,
            }
        }
        other => other,
    }
}

/// The same transfer recorded in parts (a coin reached again after it was followed) becomes
/// one flow with the total, in the order first seen.
fn merge_flows(flows: Vec<Flow>) -> Vec<Flow> {
    let mut out: Vec<Flow> = Vec::with_capacity(flows.len());
    let mut at: HashMap<String, usize> = HashMap::new();
    for f in flows {
        let key = format!(
            "{}|{:?}|{:?}|{:?}|{:?}|{}|{:?}",
            f.txid, f.from_coin, f.to_coin, f.from, f.to, f.hop, f.mixed_in
        );
        match at.get(&key) {
            Some(&i) => out[i].amount += f.amount,
            None => {
                at.insert(key, out.len());
                out.push(f);
            }
        }
    }
    out
}

/// Forward, the start address being swept with many others does not stop the trace: it may
/// be a service sweeping deposits (then the start address is a deposit address there), or
/// its owner gathering funds, e.g. a scammer sweeping victims' payments. The note says so.
fn at_start(
    start: bool,
    verdict: (Option<Confidence>, Option<String>),
    shape: &TxShape,
) -> (Option<Confidence>, Option<String>) {
    match verdict {
        (Some(_), note) if start => (
            None,
            note.or_else(|| {
                Some(match shape {
                    TxShape::BatchPayout { .. } => format!(
                        "{}: the start address paid out in a batch, either as a service paying customers or as its owner splitting funds; followed because the trace starts here",
                        shape.describe()
                    ),
                    _ => format!(
                        "{}: the start address was swept with others, either by a service (then it is a deposit address there) or by its owner gathering funds; followed because the trace starts here",
                        shape.describe()
                    ),
                })
            }),
        ),
        v => v,
    }
}

/// Bitcoin addresses only; used by callers that build seeds from user input.
pub fn parse_btc_address(s: &str) -> Result<Address, ct_core::AddressError> {
    Address::parse(Chain::Bitcoin, s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_reasons() {
        let plain = stop_reason(&ProviderError::NotFound("tx".into()), "");
        assert!(matches!(plain, StopReason::Error(e) if e.contains("not found")));
        let named = stop_reason(&ProviderError::NotFound("a".into()), "address check failed");
        assert!(matches!(named, StopReason::Error(e) if e.starts_with("address check failed")));
        assert_eq!(
            stop_reason(&ProviderError::Cancelled, ""),
            StopReason::Stopped
        );
    }
}
