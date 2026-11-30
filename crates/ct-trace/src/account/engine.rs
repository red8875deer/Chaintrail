//! The account-chain trace engine (ADR-0012, TRACING.md §4–5).
//!
//! Forward: traced funds reach an address (a *colour* marks each traced inflow); its history
//! of the asset is replayed under the allocation rule, and the traced part of every
//! outgoing transfer is followed to its recipient. When more traced funds reach an address
//! that was already replayed, it is replayed again and only the increase on each outflow is
//! followed. Backward: every inflow of an address is its own colour; the replay tells which
//! inflows funded the traced outflow, and each is followed back to its sender.

use std::collections::HashMap;

use ct_core::{
    AccountSummary, AccountTx, Address, Asset, ChainPosition, Claim, Confidence, EntityCategory,
    Label,
};
use ct_heuristics::account::{Move, contract_wallet, deposit_pattern, service_from_account};
use ct_providers::{AccountProvider, ProviderError};

use super::allocate::{AllocationRule, Bound, Event, allocate, apportion, lower_bounds, mul_div};
use super::report::{
    AccountFlow, AccountFlowRole, AccountLead, AccountSeed, AccountSmallBranch, AccountTraceConfig,
    AccountTraceReport, AccountTraceStats, SwapVia,
};
use crate::btc::{label_evidence, label_title, sanctioned_individual};
use crate::labels::LabelLookup;
use crate::report::{Direction, LabelSeen, LeadKind, Progress, StopReason};

/// An address and an asset (`None`: the native coin; else the token contract).
type Key = (Address, Option<Address>);

/// Address lookups allowed per address history of the budget.
pub const ACCOUNT_CHECKS_PER_ADDRESS: u32 = 4;
/// Replays of addresses allowed per address of the budget (traced funds can come back to an
/// address several times; past this, what is left is "not followed: budget").
pub const REPLAYS_PER_ADDRESS: u32 = 8;

/// Addresses that issue or burn tokens (mint from / burn to): Ethereum's zero address and
/// Tron's "black hole".
/// Kinds of service that give each customer deposit addresses and sweep them.
fn collects_deposits(c: EntityCategory) -> bool {
    matches!(
        c,
        EntityCategory::Exchange
            | EntityCategory::TokenIssuer
            | EntityCategory::SwapService
            | EntityCategory::PaymentProcessor
            | EntityCategory::WalletService
            | EntityCategory::Gambling
            | EntityCategory::Darknet
            | EntityCategory::Sanctioned
            | EntityCategory::UnknownService
    )
}

fn is_mint(a: &Address) -> bool {
    a.as_str() == "0x0000000000000000000000000000000000000000"
        || a.as_str() == "T9yD14Nj9j7xAB4dbGeiX9h8unkKHxuWwb"
}

/// One traced inflow of a key: where it arrived and what it carries.
#[derive(Debug, Clone)]
struct Colour {
    pos: ChainPosition,
    tx_hash: String,
    from: Option<Address>,
    time: Option<u64>,
    /// Traced amount (base units of the key's asset).
    amount: u128,
    /// Seed-asset equivalent.
    equiv: u128,
    /// Part of `amount` that is traced funds whatever the allocation rule (the
    /// rule-independent lower bound, TRACING.md §5).
    certain: u128,
    hop: u32,
    path: Vec<String>,
    mixed_at: Option<String>,
}

/// Whether two sightings are the same transfer. A transaction lookup and an address history
/// can disagree on `tx_index` (token transfer lists do not say where a transaction sits in its
/// block), so a transfer is known by its transaction, block and index within it.
fn same_transfer(a: &ChainPosition, a_hash: &str, b: &ChainPosition, b_hash: &str) -> bool {
    a_hash == b_hash && a.block_height == b.block_height && a.index == b.index
}

/// The history event that is the transfer seen elsewhere as (`tx_hash`, `pos`) with
/// `counterparty` (the sender of an inflow, the recipient of an outflow): the same position
/// if the history has it, else the first event of the same transaction with the same
/// counterparty and at least `amount` not in `taken`. Sources do not always number a
/// transaction's transfers alike (TronGrid's TRC-20 lists count an address's own transfers,
/// its transaction lookup counts event logs; Tronscan lists them in its own order).
fn find_event(
    history: &[HEvent],
    inflow: bool,
    tx_hash: &str,
    pos: &ChainPosition,
    counterparty: Option<&Address>,
    amount: u128,
    taken: &[bool],
) -> Option<usize> {
    fn side(e: &HEvent, inflow: bool) -> Option<&Address> {
        match &e.kind {
            HKind::In(from) if inflow => Some(from),
            HKind::Out(to) if !inflow => Some(to),
            _ => None,
        }
    }
    history
        .iter()
        .position(|e| side(e, inflow).is_some() && same_transfer(&e.pos, &e.tx_hash, pos, tx_hash))
        .or_else(|| {
            history.iter().enumerate().position(|(i, e)| {
                e.tx_hash == tx_hash
                    && !taken.get(i).copied().unwrap_or(false)
                    && e.amount >= amount
                    && side(e, inflow).is_some_and(|c| Some(c) == counterparty)
            })
        })
}

#[derive(Debug, Clone)]
enum HKind {
    In(Address),
    Out(Address),
    Fee,
}

/// Order of a movement's kind within a Tron block: incoming, fees, outgoing.
fn rank(k: &HKind) -> u8 {
    match k {
        HKind::In(_) => 0,
        HKind::Fee => 1,
        HKind::Out(_) => 2,
    }
}

/// The key that puts an address's movements in chain order. Ethereum: exact position, then
/// hash. Tron sources do not say where a transaction sits in its block (`tx_index` 0), so
/// within a block incoming transfers are taken to come first (an address cannot spend what
/// it has not received), then fees, then outgoing transfers, each by transaction and
/// position. Used for the history and for every replay of it, so both agree.
fn chain_order<'k>(
    tron: bool,
    pos: &ChainPosition,
    rank: u8,
    tx_hash: &'k str,
) -> (u64, u8, &'k str, ChainPosition, &'k str) {
    if tron {
        (pos.block_height, rank, tx_hash, *pos, "")
    } else {
        (pos.block_height, 0, "", *pos, tx_hash)
    }
}

#[derive(Debug, Clone)]
struct HEvent {
    pos: ChainPosition,
    tx_hash: String,
    time: u64,
    kind: HKind,
    amount: u128,
}

/// What became of a key that is not followed: its lead holds every traced inflow (forward)
/// or traced outflow (backward) not sent on before it ended.
#[derive(Debug, Clone)]
struct Terminal {
    lead: usize,
}

#[derive(Default)]
struct KeyState {
    asset: Option<Asset>,
    colours: Vec<Colour>,
    /// Seed-equivalent received since the key was last processed (queue priority).
    pending: u128,
    decided: bool,
    terminal: Option<Terminal>,
    history: Option<Vec<HEvent>>,
    /// Traced (amount, equivalent) already sent on per outflow (forward) or already traced
    /// back per target (backward), by position.
    emitted: HashMap<ChainPosition, (u128, u128)>,
    /// Forward: the lower bound already sent on per outflow, by position.
    emitted_certain: HashMap<ChainPosition, u128>,
    rest_lead: Option<usize>,
    parked_lead: Option<(usize, u128, u128)>,
    /// Backward: the outflows of this address whose funding is traced back, with the traced
    /// amount and equivalent (by position).
    targets: HashMap<ChainPosition, Colour>,
    /// Backward: a contract whose payments are swap outputs, traced back through what the
    /// recipients gave for them.
    swap: bool,
}

pub struct AccountTracer<'a> {
    provider: &'a dyn AccountProvider,
    labels: &'a dyn LabelLookup,
    config: AccountTraceConfig,
    min_amount: u128,
    start: Option<Address>,
    keys: HashMap<Key, KeyState>,
    order: Vec<Key>,
    summaries: HashMap<Address, Result<AccountSummary, String>>,
    txs: HashMap<String, AccountTx>,
    leads: Vec<AccountLead>,
    flows: Vec<AccountFlow>,
    labels_seen: Vec<LabelSeen>,
    small: Vec<AccountSmallBranch>,
    stats: AccountTraceStats,
    replays: u32,
}

/// Trace an account-chain transfer forward or backward.
pub async fn trace_account(
    provider: &dyn AccountProvider,
    labels: &dyn LabelLookup,
    seed: AccountSeed,
    config: AccountTraceConfig,
    progress: &mut (dyn FnMut(Progress) + Send),
) -> Result<AccountTraceReport, ProviderError> {
    let chain = provider.chain();
    let tx = provider.tx(&seed.tx_hash).await?;
    if !tx.success {
        return Err(ProviderError::InvalidInput(format!(
            "transaction {} failed: it moved no value",
            seed.tx_hash
        )));
    }
    if let Some(h) = config.as_of_height {
        match &tx.block {
            Some(b) if b.height <= h => {}
            Some(b) => {
                return Err(ProviderError::InvalidInput(format!(
                    "transaction {} is in block {}, after block {h}: it did not exist yet",
                    seed.tx_hash, b.height
                )));
            }
            None => {
                return Err(ProviderError::InvalidInput(format!(
                    "transaction {} is not confirmed: it is not in the chain as of block {h}",
                    seed.tx_hash
                )));
            }
        }
    }
    let seed_transfers: Vec<_> = tx
        .transfers
        .iter()
        .filter(|t| t.to == seed.to && t.asset.contract == seed.token && t.from != t.to)
        .cloned()
        .collect();
    let Some(first) = seed_transfers.first() else {
        return Err(ProviderError::InvalidInput(format!(
            "transaction {} paid {} nothing in {}",
            seed.tx_hash,
            seed.to,
            seed.token
                .as_ref()
                .map(|t| format!("token {t}"))
                .unwrap_or_else(|| chain.native_symbol().into())
        )));
    };
    let seed_asset = first.asset.clone();
    let seed_from = first.from.clone();
    let total: u128 = seed_transfers
        .iter()
        .try_fold(0u128, |acc, t| acc.checked_add(t.amount.raw))
        .ok_or_else(|| {
            ProviderError::InvalidInput(format!(
                "the transfers of {} are too large to add up (typical of spam tokens)",
                seed.tx_hash
            ))
        })?;
    let seed_amount = match config.seed_share {
        Some(s) if s > total => {
            return Err(ProviderError::InvalidInput(format!(
                "the share to follow ({s}) is more than the transfer ({total})"
            )));
        }
        // Never read as "all of it": a continuation of nothing has nothing to follow.
        Some(0) => {
            return Err(ProviderError::InvalidInput(
                "the share to follow is 0: there is nothing to trace".into(),
            ));
        }
        Some(s) => s,
        None => total,
    };
    let min_amount = match config.min_amount {
        Some(m) if m > seed_amount => {
            return Err(ProviderError::InvalidInput(format!(
                "the minimum branch ({m}) is more than the traced amount ({seed_amount})"
            )));
        }
        Some(m) => m.max(1),
        None => (seed_amount / 1_000).max(1),
    };
    let mut t = AccountTracer {
        provider,
        labels,
        min_amount,
        start: (config.direction == Direction::Forward).then(|| seed.to.clone()),
        config,
        keys: HashMap::new(),
        order: Vec::new(),
        summaries: HashMap::new(),
        txs: HashMap::new(),
        leads: Vec::new(),
        flows: Vec::new(),
        labels_seen: Vec::new(),
        small: Vec::new(),
        stats: AccountTraceStats::default(),
        replays: 0,
    };
    t.txs.insert(tx.hash.clone(), tx.clone());
    t.stats.requests += 1;
    let time = tx.block.as_ref().map(|b| b.time);
    let weights: Vec<u128> = seed_transfers.iter().map(|t| t.amount.raw).collect();
    let shares = apportion(seed_amount, &weights);
    for (tr, share) in seed_transfers.iter().zip(shares) {
        if share == 0 {
            continue;
        }
        let colour = Colour {
            pos: tr.position(),
            tx_hash: tr.tx_hash.clone(),
            // The address next to it on the path: forward the sender, backward the recipient
            // (whose funding the sender's outflow is).
            from: Some(match t.config.direction {
                Direction::Forward => tr.from.clone(),
                Direction::Backward => tr.to.clone(),
            }),
            time,
            amount: share,
            equiv: share,
            // A continuation of funds already mixed starts as an allocation.
            certain: if t.config.mixed_in.is_some() {
                0
            } else {
                share
            },
            hop: 0,
            path: vec![tr.tx_hash.clone()],
            mixed_at: t.config.mixed_in.clone(),
        };
        match t.config.direction {
            // Forward: the recipient holds the traced funds.
            Direction::Forward => {
                t.add_colour((seed.to.clone(), seed.token.clone()), &seed_asset, colour)
            }
            // Backward: the sender's outflow is what is traced back.
            Direction::Backward => {
                t.add_target((tr.from.clone(), seed.token.clone()), &seed_asset, colour)
            }
        }
    }
    t.run(progress).await;
    t.finish();
    let seed_text = format!("{} → {} ({})", seed.tx_hash, seed.to, seed_asset.symbol);
    Ok(AccountTraceReport {
        chain,
        direction: t.config.direction,
        seed: seed_text,
        seed_asset,
        seed_amount,
        seed_tx: tx.hash.clone(),
        seed_from: seed_from.clone(),
        seed_to: seed.to.clone(),
        seed_time: tx.block.as_ref().map(|b| b.time),
        seed_transfer_amount: total,
        min_amount,
        allocation: t.config.rule.as_str().to_string(),
        config: t.config,
        leads: t.leads,
        flows: t.flows,
        labels_seen: t.labels_seen,
        stats: t.stats,
        small_branches: t.small,
    })
}

impl<'a> AccountTracer<'a> {
    fn state(&mut self, key: &Key, asset: &Asset) -> &mut KeyState {
        if !self.keys.contains_key(key) {
            self.order.push(key.clone());
        }
        let st = self.keys.entry(key.clone()).or_default();
        if st.asset.is_none() {
            st.asset = Some(asset.clone());
        }
        st
    }

    /// Traced funds arrive at a key (forward).
    fn add_colour(&mut self, key: Key, asset: &Asset, c: Colour) {
        let st = self.state(&key, asset);
        st.pending += c.equiv.max(1);
        match st
            .colours
            .iter_mut()
            .find(|x| same_transfer(&x.pos, &x.tx_hash, &c.pos, &c.tx_hash))
        {
            Some(x) => {
                x.amount += c.amount;
                x.equiv += c.equiv;
                x.certain += c.certain;
                if c.hop < x.hop {
                    x.hop = c.hop;
                    x.path = c.path;
                }
                if x.mixed_at.is_none() {
                    x.mixed_at = c.mixed_at;
                }
            }
            None => st.colours.push(c),
        }
    }

    /// An outflow whose funding is traced back (backward).
    fn add_target(&mut self, key: Key, asset: &Asset, c: Colour) {
        let st = self.state(&key, asset);
        st.pending += c.equiv.max(1);
        match st.targets.get_mut(&c.pos) {
            Some(x) => {
                x.amount += c.amount;
                x.equiv += c.equiv;
                x.certain += c.certain;
                if c.hop < x.hop {
                    x.hop = c.hop;
                    x.path = c.path;
                }
            }
            None => {
                st.targets.insert(c.pos, c);
            }
        }
    }

    async fn run(&mut self, progress: &mut (dyn FnMut(Progress) + Send)) {
        let replay_budget = self
            .config
            .max_addresses
            .saturating_mul(REPLAYS_PER_ADDRESS);
        loop {
            // Largest pending traced value first, so a limited budget goes to the biggest flows.
            let next = self
                .order
                .iter()
                .filter(|k| self.keys[*k].pending > 0)
                .max_by_key(|k| self.keys[*k].pending)
                .cloned();
            let Some(key) = next else { break };
            progress(Progress {
                txs_examined: self.stats.histories,
                pending: self
                    .order
                    .iter()
                    .filter(|k| self.keys[*k].pending > 0)
                    .count(),
                leads: self.leads.len(),
            });
            self.keys.get_mut(&key).expect("known").pending = 0;
            if self.replays >= replay_budget {
                self.stats.budget_exhausted = true;
                self.terminate(&key, Terminate::Unexplored(StopReason::Budget));
                continue;
            }
            self.replays += 1;
            match self.config.direction {
                Direction::Forward => self.forward(&key).await,
                Direction::Backward => self.backward(&key).await,
            }
        }
    }

    // ---- lookups --------------------------------------------------------------------------

    fn check_budget(&self) -> u32 {
        self.config
            .max_addresses
            .saturating_mul(ACCOUNT_CHECKS_PER_ADDRESS)
            .max(20)
    }

    /// The address's summary, cached. `Ok(None)` when checks are off or their budget is spent.
    async fn summary(&mut self, a: &Address) -> Result<Option<AccountSummary>, String> {
        if let Some(r) = self.summaries.get(a) {
            return r.clone().map(Some);
        }
        if !self.config.check_addresses || self.stats.addresses_checked >= self.check_budget() {
            return Ok(None);
        }
        self.stats.addresses_checked += 1;
        let r = self.provider.account(a).await.map_err(|e| e.to_string());
        self.summaries.insert(a.clone(), r.clone());
        r.map(Some)
    }

    async fn tx(&mut self, hash: &str) -> Result<AccountTx, ProviderError> {
        if let Some(t) = self.txs.get(hash) {
            return Ok(t.clone());
        }
        self.stats.requests += 1;
        let t = self.provider.tx(hash).await?;
        self.txs.insert(hash.to_string(), t.clone());
        Ok(t)
    }

    /// The address's full history of the asset, oldest first. `Err(None)`: longer than the
    /// limit; `Err(Some(e))`: a data error.
    async fn history(&mut self, key: &Key) -> Result<Vec<HEvent>, Option<String>> {
        let (address, token) = key;
        let mut events = Vec::new();
        let mut cursor: Option<String> = None;
        // Cursors already used: a source that hands one out twice would page forever.
        let mut seen = std::collections::HashSet::new();
        self.stats.histories += 1;
        loop {
            self.stats.requests += 1;
            let page = self
                .provider
                .history(address, token.as_ref(), cursor.as_deref())
                .await
                .map_err(|e| Some(e.to_string()))?;
            // As of a block: later movements had not happened. Pages run oldest first, so
            // once one reaches past it, no later page is needed.
            let as_of = self.config.as_of_height;
            let past = |h: u64| as_of.is_some_and(|a| h > a);
            let reached_end = page.transfers.iter().any(|t| past(t.block_height))
                || page.fees.iter().any(|f| past(f.block_height));
            for t in page.transfers {
                if past(t.block_height) {
                    continue;
                }
                if t.from == t.to {
                    continue; // a transfer to oneself moves nothing
                }
                let kind = if &t.to == address {
                    HKind::In(t.from.clone())
                } else if &t.from == address {
                    HKind::Out(t.to.clone())
                } else {
                    continue;
                };
                events.push(HEvent {
                    pos: t.position(),
                    tx_hash: t.tx_hash,
                    time: t.time,
                    kind,
                    amount: t.amount.raw,
                });
            }
            for f in page.fees {
                if f.amount > 0 && !past(f.block_height) {
                    events.push(HEvent {
                        pos: f.position(),
                        tx_hash: f.tx_hash,
                        time: f.time,
                        kind: HKind::Fee,
                        amount: f.amount,
                    });
                }
            }
            if events.len() as u32 > self.config.max_history {
                return Err(None);
            }
            if reached_end {
                break;
            }
            match page.next {
                Some(n) if seen.insert(n.clone()) => cursor = Some(n),
                Some(n) => {
                    return Err(Some(format!(
                        "the data source repeated a page of the history ({n})"
                    )));
                }
                None => break,
            }
        }
        let tron = self.provider.chain() == ct_core::Chain::Tron;
        events.sort_by(|a, b| {
            chain_order(tron, &a.pos, rank(&a.kind), &a.tx_hash).cmp(&chain_order(
                tron,
                &b.pos,
                rank(&b.kind),
                &b.tx_hash,
            ))
        });
        Ok(events)
    }

    fn stops_at(&self, label: &Label) -> bool {
        label.category.is_endpoint()
            && !sanctioned_individual(label)
            && label.claim.confidence() >= self.config.stop_confidence
    }

    /// A perpetrator's or a person's wallet: followed through, whatever its activity.
    fn followed_through(&self, label: &Label) -> bool {
        (!label.category.is_endpoint() || sanctioned_individual(label))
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

    // ---- leads ----------------------------------------------------------------------------

    fn key_asset(&self, key: &Key) -> Asset {
        self.keys[key].asset.clone().expect("asset known")
    }

    /// Ends a key: every traced inflow (forward) or traced outflow (backward) goes into one lead.
    fn terminate(&mut self, key: &Key, how: Terminate) {
        let asset = self.key_asset(key);
        let st = &self.keys[key];
        let items: Vec<Colour> = match self.config.direction {
            Direction::Forward => st.colours.clone(),
            Direction::Backward => st.targets.values().cloned().collect(),
        };
        let mixed_in = items.iter().find_map(|c| c.mixed_at.clone());
        // Earlier replays (or swaps traced back) may already have sent part of these funds
        // on, and part may still be held: only the rest ends here.
        let sent: (u128, u128) = st
            .emitted
            .values()
            .fold((0, 0), |acc, v| (acc.0 + v.0, acc.1 + v.1));
        let rest = st
            .rest_lead
            .map(|i| (self.leads[i].amount, self.leads[i].seed_equivalent))
            .unwrap_or_default();
        let amount = items
            .iter()
            .map(|c| c.amount)
            .sum::<u128>()
            .saturating_sub(sent.0 + rest.0);
        let equiv = items
            .iter()
            .map(|c| c.equiv)
            .sum::<u128>()
            .saturating_sub(sent.1 + rest.1);
        // Sure funds that arrived, less everything that may have left or is still held.
        let certain = items
            .iter()
            .map(|c| c.certain)
            .sum::<u128>()
            .saturating_sub(sent.0 + rest.0)
            .min(amount);
        if let Some(term) = st.terminal.clone() {
            // More funds reached a key that already ended: its lead takes them.
            let lead = &mut self.leads[term.lead];
            lead.amount = amount;
            lead.seed_equivalent = equiv;
            lead.certain = certain;
            self.note_mixing(term.lead, mixed_in);
            return;
        }
        // Funds parked here at the hop limit end here too (they are at this address).
        if let Some((i, _, _)) = self.keys[key].parked_lead {
            self.leads[i].amount = 0;
            self.leads[i].seed_equivalent = 0;
            self.keys.get_mut(key).expect("known").parked_lead = None;
        }
        let main = items
            .iter()
            .min_by_key(|c| c.hop)
            .cloned()
            .expect("a key has traced funds before it ends");
        let (kind, title, category, claim) = match how {
            Terminate::Unexplored(stop) => {
                let title = match &stop {
                    StopReason::HopLimit => "Not followed: hop limit reached".to_string(),
                    StopReason::Budget => "Not followed: budget used up".to_string(),
                    StopReason::Error(e) => format!("Not followed: data error ({e})"),
                    StopReason::Stopped => "Not followed: trace stopped by you".to_string(),
                };
                (
                    LeadKind::Unexplored { stop },
                    title,
                    None,
                    amount_claim(&mixed_in, self.config.rule),
                )
            }
            Terminate::Endpoint {
                title,
                category,
                claim,
            } => (LeadKind::Endpoint, title, Some(category), claim),
            Terminate::Origin { title, claim } => (LeadKind::Mined, title, None, claim),
            Terminate::Burned { title } => (LeadKind::Burned, title, None, Claim::Fact),
            // Only reached with a lead in place (handled above).
            Terminate::Absorb => return,
        };
        let confidence = claim.confidence();
        self.leads.push(AccountLead {
            kind,
            title,
            category,
            address: Some(key.0.clone()),
            via: main.from.clone(),
            tx_hash: Some(main.tx_hash.clone()),
            asset,
            amount,
            seed_equivalent: equiv,
            certain,
            first_time: items.iter().filter_map(|c| c.time).min(),
            hops: main.hop,
            confidence,
            claim,
            path: main.path.clone(),
            mixed_in,
        });
        let lead = self.leads.len() - 1;
        let st = self.keys.get_mut(key).expect("known");
        st.decided = true;
        st.terminal = Some(Terminal { lead });
    }

    /// A lead that takes more funds after it was made: once any of them were mixed with other
    /// funds, its amount is an allocation (and a lead whose claim was only about the amount,
    /// funds at rest or not followed, becomes an inference about it).
    fn note_mixing(&mut self, lead: usize, mixed_in: Option<String>) {
        let rule = self.config.rule;
        let l = &mut self.leads[lead];
        let Some(m) = mixed_in else { return };
        if l.mixed_in.is_some() {
            return;
        }
        l.mixed_in = Some(m.clone());
        if l.claim == Claim::Fact
            && matches!(l.kind, LeadKind::AtRest | LeadKind::Unexplored { .. })
        {
            l.claim = amount_claim(&Some(m), rule);
            l.confidence = l.claim.confidence();
        }
    }

    /// Endpoint, origin or stop decided from labels and the address's summary (no history).
    async fn classify(&mut self, key: &Key, exempt: bool) -> Option<Terminate> {
        let address = key.0.clone();
        // Before labels: some packs name the zero address, which would hide every mint/burn.
        if is_mint(&address) {
            let symbol = self.key_asset(key).symbol;
            return Some(match self.config.direction {
                Direction::Backward => Terminate::Origin {
                    title: format!("Newly issued {symbol}"),
                    claim: Claim::Fact,
                },
                Direction::Forward => Terminate::Burned {
                    title: format!("Destroyed: {symbol} sent to the zero address (burned)"),
                },
            });
        }
        let label = self.labels.lookup(&address);
        let mut followed = false;
        if let Some(l) = label.clone() {
            if !exempt && self.stops_at(&l) {
                let claim = l.claim.clone();
                let category = l.category;
                let title = label_title(&l);
                self.saw_label(l);
                return Some(Terminate::Endpoint {
                    title,
                    category,
                    claim,
                });
            }
            followed = self.followed_through(&l);
            self.saw_label(l);
        }
        match self.summary(&address).await {
            Err(e) => {
                return Some(Terminate::Unexplored(StopReason::Error(format!(
                    "could not check {address}: {e}"
                ))));
            }
            Ok(Some(s)) => {
                // A smart-contract wallet (Safe) holds its owners' funds like a plain address:
                // followed, not an endpoint.
                if s.is_contract && !contract_wallet(&s) {
                    return Some(contract_endpoint(&s));
                }
                if !exempt
                    && !followed
                    && let Some(hint) = service_from_account(&s)
                    && hint.confidence >= self.config.stop_confidence
                {
                    return Some(Terminate::Endpoint {
                        title: "Likely service (busy wallet)".into(),
                        category: EntityCategory::UnknownService,
                        claim: Claim::Inference {
                            heuristic: "service.busy_wallet".into(),
                            confidence: hint.confidence,
                            evidence: hint.evidence,
                        },
                    });
                }
            }
            Ok(None) => {}
        }
        if followed {
            return None;
        }
        None
    }

    /// Loads the key's history once; ends the key if it cannot be loaded or is too long.
    async fn ensure_history(&mut self, key: &Key, exempt: bool) -> bool {
        if self.keys[key].history.is_some() {
            return true;
        }
        if self.stats.histories >= self.config.max_addresses {
            self.stats.budget_exhausted = true;
            self.terminate(key, Terminate::Unexplored(StopReason::Budget));
            return false;
        }
        match self.history(key).await {
            Ok(h) => {
                self.keys.get_mut(key).expect("known").history = Some(h);
                true
            }
            Err(Some(e)) => {
                self.terminate(key, Terminate::Unexplored(StopReason::Error(e)));
                false
            }
            Err(None) if exempt => {
                self.terminate(
                    key,
                    Terminate::Unexplored(StopReason::Error(format!(
                        "the address has more than {} movements of {}; raise the history limit",
                        self.config.max_history,
                        self.key_asset(key).symbol
                    ))),
                );
                false
            }
            Err(None) => {
                let symbol = self.key_asset(key).symbol;
                self.terminate(
                    key,
                    Terminate::Endpoint {
                        title: "Likely service (busy wallet)".into(),
                        category: EntityCategory::UnknownService,
                        claim: Claim::Inference {
                            heuristic: "service.busy_wallet".into(),
                            confidence: Confidence::Medium,
                            evidence: vec![format!(
                                "the address has more than {} movements of {symbol} (busy wallet)",
                                self.config.max_history
                            )],
                        },
                    },
                );
                false
            }
        }
    }

    // ---- forward --------------------------------------------------------------------------

    async fn forward(&mut self, key: &Key) {
        if self.keys[key].terminal.is_some() {
            self.terminate(key, Terminate::Absorb);
            return;
        }
        let exempt = self.start.as_ref() == Some(&key.0);
        if !self.keys[key].decided {
            self.keys.get_mut(key).expect("known").decided = true;
            if let Some(end) = self.classify(key, exempt).await {
                self.terminate(key, end);
                return;
            }
        }
        // Funds at the hop limit are not followed (they are reported at the end unless a
        // shorter route reached the same inflow).
        let max_hops = self.config.max_hops;
        if self.keys[key].colours.iter().all(|c| c.hop >= max_hops) {
            self.park(key);
            return;
        }
        if !self.ensure_history(key, exempt).await {
            return;
        }
        if !exempt && let Some(end) = self.deposit_check(key).await {
            self.terminate(key, end);
            return;
        }
        self.replay_forward(key).await;
        self.park(key);
    }

    /// Reports traced inflows at the hop limit as "not followed".
    fn park(&mut self, key: &Key) {
        let max_hops = self.config.max_hops;
        let parked: Vec<Colour> = self.keys[key]
            .colours
            .iter()
            .filter(|c| c.hop >= max_hops)
            .cloned()
            .collect();
        let amount: u128 = parked.iter().map(|c| c.amount).sum();
        let equiv: u128 = parked.iter().map(|c| c.equiv).sum();
        let certain: u128 = parked.iter().map(|c| c.certain).sum();
        match self.keys[key].parked_lead {
            // Always what is parked now: an inflow first reached by a long route and later
            // by a shorter one is followed, and leaves this lead.
            Some((i, _, _)) => {
                self.leads[i].amount = amount;
                self.leads[i].seed_equivalent = equiv;
                self.leads[i].certain = certain;
                self.keys.get_mut(key).expect("known").parked_lead = Some((i, amount, equiv));
                self.note_mixing(i, parked.iter().find_map(|c| c.mixed_at.clone()));
            }
            None if parked.is_empty() => {}
            None => {
                let main = parked
                    .iter()
                    .min_by_key(|c| c.hop)
                    .expect("non-empty")
                    .clone();
                let mixed_in = parked.iter().find_map(|c| c.mixed_at.clone());
                self.leads.push(AccountLead {
                    kind: LeadKind::Unexplored {
                        stop: StopReason::HopLimit,
                    },
                    title: "Not followed: hop limit reached".into(),
                    category: None,
                    address: Some(key.0.clone()),
                    via: main.from.clone(),
                    tx_hash: Some(main.tx_hash.clone()),
                    asset: self.key_asset(key),
                    amount,
                    seed_equivalent: equiv,
                    certain,
                    first_time: main.time,
                    hops: main.hop,
                    confidence: amount_claim(&mixed_in, self.config.rule).confidence(),
                    claim: amount_claim(&mixed_in, self.config.rule),
                    path: main.path,
                    mixed_in,
                });
                let i = self.leads.len() - 1;
                self.keys.get_mut(key).expect("known").parked_lead = Some((i, amount, equiv));
            }
        }
    }

    /// The deposit-address pattern: everything forwarded to one busy or labelled wallet.
    async fn deposit_check(&mut self, key: &Key) -> Option<Terminate> {
        let history = self.keys[key].history.clone()?;
        let mut dest: Option<Address> = None;
        for e in &history {
            if let HKind::Out(to) = &e.kind {
                match &dest {
                    None => dest = Some(to.clone()),
                    Some(d) if d == to => {}
                    Some(_) => return None,
                }
            }
        }
        let dest = dest?;
        let label = self.labels.lookup(&dest);
        // Only custodial services collect deposits: a wallet that always pays the same DEX
        // pool, bridge or protocol is swapping or bridging (decoded when replayed), not a
        // deposit address of it.
        if label
            .as_ref()
            .is_some_and(|l| self.stops_at(l) && !collects_deposits(l.category))
        {
            return None;
        }
        let labelled = label.as_ref().is_some_and(|l| self.stops_at(l));
        let busy = if labelled {
            true
        } else {
            match self.summary(&dest).await {
                Ok(Some(s)) => !s.is_contract && service_from_account(&s).is_some(),
                _ => false,
            }
        };
        let moves: Vec<Move<'_>> = history
            .iter()
            .filter_map(|e| match &e.kind {
                HKind::In(from) => Some(Move::In {
                    from,
                    amount: e.amount,
                }),
                HKind::Out(to) => Some(Move::Out {
                    to,
                    amount: e.amount,
                }),
                HKind::Fee => None,
            })
            .collect();
        let mut p = deposit_pattern(&moves, |d| *d == dest && busy)?;
        // Gas funding: a token deposit address gets its first native coin (to pay the sweep's
        // fee) from the service; from the collecting wallet itself, the link is strong.
        if key.1.is_some()
            && let Some(funder) = self.first_native_funder(&key.0).await
        {
            if funder == dest {
                p.evidence.push(format!(
                    "its first {} (for fees) came from {dest} too",
                    self.native_symbol()
                ));
                p.confidence = Confidence::High;
            } else {
                p.evidence.push(format!(
                    "its first {} (for fees) came from {funder}",
                    self.native_symbol()
                ));
            }
        }
        let mut evidence = p.evidence.clone();
        let (title, category, confidence) = match label.filter(|_| labelled) {
            Some(l) => {
                evidence.push(label_evidence(&l));
                let t = format!("Likely {}: deposit address", label_title(&l));
                let c = l.category;
                let conf = p.confidence.min(l.claim.confidence());
                self.saw_label(l);
                (t, c, conf)
            }
            None => (
                "Likely service: deposit address".to_string(),
                EntityCategory::UnknownService,
                p.confidence,
            ),
        };
        Some(Terminate::Endpoint {
            title,
            category,
            claim: Claim::Inference {
                heuristic: "account.deposit_address".into(),
                confidence,
                evidence,
            },
        })
    }

    fn native_symbol(&self) -> &'static str {
        self.provider.chain().native_symbol()
    }

    /// Who first sent the address native coin (one page of its native history).
    async fn first_native_funder(&mut self, address: &Address) -> Option<Address> {
        self.stats.requests += 1;
        let page = self.provider.history(address, None, None).await.ok()?;
        let as_of = self.config.as_of_height;
        page.transfers
            .into_iter()
            .filter(|t| as_of.is_none_or(|h| t.block_height <= h))
            .filter(|t| &t.to == address && &t.from != address && t.amount.raw > 0)
            .min_by_key(|t| t.position())
            .map(|t| t.from)
    }

    async fn replay_forward(&mut self, key: &Key) {
        let asset = self.key_asset(key);
        let history = self.keys[key].history.clone().unwrap_or_default();
        let max_hops = self.config.max_hops;
        let colours: Vec<Colour> = self.keys[key]
            .colours
            .iter()
            .filter(|c| c.hop < max_hops)
            .cloned()
            .collect();
        // The replayed timeline: history events, traced inflows coloured. An inflow the
        // history does not show (it should) is added where it happened.
        let mut timeline: Vec<(ChainPosition, Event, Option<usize>)> = Vec::new();
        // The transaction of each inflow entry (empty for outflows: they name their event).
        let mut inflow_tx: Vec<String> = Vec::new();
        let mut placed = vec![false; colours.len()];
        // Which history event each traced inflow is.
        let mut taken = vec![false; history.len()];
        let mut event_of: Vec<Option<usize>> = vec![None; colours.len()];
        for exact in [true, false] {
            for (ci, c) in colours.iter().enumerate() {
                if event_of[ci].is_some() {
                    continue;
                }
                let found = if exact {
                    history.iter().position(|e| {
                        matches!(e.kind, HKind::In(_))
                            && same_transfer(&c.pos, &c.tx_hash, &e.pos, &e.tx_hash)
                    })
                } else {
                    find_event(
                        &history,
                        true,
                        &c.tx_hash,
                        &c.pos,
                        c.from.as_ref(),
                        c.amount,
                        &taken,
                    )
                };
                if let Some(i) = found {
                    event_of[ci] = Some(i);
                    taken[i] = true;
                }
            }
        }
        for (hi, e) in history.iter().enumerate() {
            match &e.kind {
                HKind::In(_) => {
                    let mut left = e.amount;
                    for (ci, c) in colours.iter().enumerate() {
                        if !placed[ci] && event_of[ci] == Some(hi) {
                            let a = c.amount.min(left);
                            if a < c.amount {
                                self.stats.over_allocated +=
                                    c.equiv - mul_div(c.equiv, a, c.amount);
                            }
                            left -= a;
                            placed[ci] = true;
                            timeline.push((
                                e.pos,
                                Event::In {
                                    amount: a,
                                    colour: Some(ci),
                                },
                                None,
                            ));
                            inflow_tx.push(e.tx_hash.clone());
                        }
                    }
                    if left > 0 {
                        timeline.push((
                            e.pos,
                            Event::In {
                                amount: left,
                                colour: None,
                            },
                            None,
                        ));
                        inflow_tx.push(e.tx_hash.clone());
                    }
                }
                HKind::Out(_) | HKind::Fee => {
                    timeline.push((e.pos, Event::Out { amount: e.amount }, Some(hi)));
                    inflow_tx.push(String::new());
                }
            }
        }
        for (ci, c) in colours.iter().enumerate() {
            if !placed[ci] {
                timeline.push((
                    c.pos,
                    Event::In {
                        amount: c.amount,
                        colour: Some(ci),
                    },
                    None,
                ));
                inflow_tx.push(c.tx_hash.clone());
            }
        }
        // In the history's chain order (stable: within one position history order is kept;
        // added inflows come after). Each entry's transaction and kind: from its history
        // event, or for an added inflow, from its colour.
        let tron = self.provider.chain() == ct_core::Chain::Tron;
        let mut order: Vec<usize> = (0..timeline.len()).collect();
        {
            let key_of = |i: usize| {
                let (pos, e, hist) = &timeline[i];
                let (r, tx) = match (hist, e) {
                    (Some(hi), _) => (rank(&history[*hi].kind), history[*hi].tx_hash.as_str()),
                    (None, _) => (0, inflow_tx[i].as_str()),
                };
                chain_order(tron, pos, r, tx)
            };
            order.sort_by(|a, b| key_of(*a).cmp(&key_of(*b)));
        }
        let timeline: Vec<(ChainPosition, Event, Option<usize>)> =
            order.into_iter().map(|i| timeline[i]).collect();
        let events: Vec<Event> = timeline.iter().map(|(_, e, _)| *e).collect();
        let alloc = allocate(&events, colours.len(), self.config.rule);
        // What each outflow (and the end) carries of sure traced funds, whatever the rule.
        let bounds = lower_bounds(
            &events
                .iter()
                .map(|e| match *e {
                    Event::In {
                        amount,
                        colour: Some(ci),
                    } => {
                        let sure = colours[ci].certain.min(amount);
                        Bound::In {
                            sure,
                            other: amount - sure,
                        }
                    }
                    Event::In {
                        amount,
                        colour: None,
                    } => Bound::In {
                        sure: 0,
                        other: amount,
                    },
                    Event::Out { amount } => Bound::Out { amount },
                })
                .collect::<Vec<_>>(),
        );
        if alloc.shortfall > 0 {
            self.stats.shortfalls += 1;
        }
        // Seed equivalents follow each colour's amounts.
        let mut equiv_parts: Vec<Vec<u128>> = Vec::new();
        let mut where_parts: Vec<Vec<usize>> = Vec::new();
        for (ci, c) in colours.iter().enumerate() {
            let mut weights = Vec::new();
            let mut at = Vec::new();
            for (i, p) in alloc.parts.iter().enumerate() {
                if let Some((_, a)) = p.iter().find(|(k, _)| *k == ci) {
                    weights.push(*a);
                    at.push(i);
                }
            }
            weights.push(
                alloc
                    .end
                    .iter()
                    .find(|(k, _)| *k == ci)
                    .map_or(0, |(_, a)| *a),
            );
            at.push(usize::MAX);
            equiv_parts.push(apportion(c.equiv, &weights));
            where_parts.push(at);
        }
        let equiv_of = |ci: usize, event: usize| -> u128 {
            where_parts[ci]
                .iter()
                .position(|e| *e == event)
                .map_or(0, |j| equiv_parts[ci][j])
        };
        for (i, (pos, _, hist)) in timeline.iter().enumerate() {
            let Some(hi) = hist else { continue };
            if alloc.parts[i].is_empty() {
                continue;
            }
            let amount: u128 = alloc.parts[i].iter().map(|(_, a)| a).sum();
            let equiv: u128 = alloc.parts[i].iter().map(|(c, _)| equiv_of(*c, i)).sum();
            let (sent_a, sent_e) = self.keys[key].emitted.get(pos).copied().unwrap_or_default();
            if equiv < sent_e {
                self.stats.over_allocated += sent_e - equiv;
            }
            let (da, de) = (amount.saturating_sub(sent_a), equiv.saturating_sub(sent_e));
            if da == 0 && de == 0 {
                continue;
            }
            let sure = bounds[i].min(amount);
            let sent_c = self.keys[key]
                .emitted_certain
                .get(pos)
                .copied()
                .unwrap_or_default();
            let dc = sure.saturating_sub(sent_c).min(da);
            let st = self.keys.get_mut(key).expect("known");
            st.emitted
                .insert(*pos, (sent_a.max(amount), sent_e.max(equiv)));
            st.emitted_certain.insert(*pos, sent_c + dc);
            let main_ci = alloc.parts[i]
                .iter()
                .max_by_key(|(_, a)| *a)
                .map(|(c, _)| *c)
                .expect("non-empty");
            let main = colours[main_ci].clone();
            let event = history[*hi].clone();
            let mixed_at = colours
                .iter()
                .enumerate()
                .filter(|(ci, _)| alloc.parts[i].iter().any(|(k, _)| k == ci))
                .find_map(|(_, c)| c.mixed_at.clone())
                .or_else(|| alloc.mixed[i].then(|| event.tx_hash.clone()));
            match &event.kind {
                HKind::Fee => self.stats.fees += de,
                HKind::Out(to) => {
                    self.emit_out(key, &asset, &event, to, (da, de, dc), &main, mixed_at)
                        .await
                }
                HKind::In(_) => {}
            }
        }
        // What is still held.
        let rest_amount: u128 = alloc.end.iter().map(|(_, a)| a).sum();
        let rest_equiv: u128 = colours
            .iter()
            .enumerate()
            .map(|(ci, _)| equiv_of(ci, usize::MAX))
            .sum();
        let rest_certain = bounds.last().copied().unwrap_or(0).min(rest_amount);
        self.set_rest(
            key,
            &asset,
            (rest_amount, rest_equiv, rest_certain),
            &colours,
            &alloc,
        );
    }

    fn set_rest(
        &mut self,
        key: &Key,
        asset: &Asset,
        (amount, equiv, certain): (u128, u128, u128),
        colours: &[Colour],
        alloc: &super::allocate::Allocation,
    ) {
        let held: Vec<&Colour> = colours
            .iter()
            .enumerate()
            .filter(|(ci, _)| alloc.end.iter().any(|(k, _)| k == ci))
            .map(|(_, c)| c)
            .collect();
        let main = held
            .iter()
            .min_by_key(|c| c.hop)
            .map(|c| (*c).clone())
            .or_else(|| colours.first().cloned())
            .expect("traced funds");
        // Still held, but the address also held other funds since they arrived (or an
        // inflow was already an allocation): the amount is an allocation.
        let mixed_in = held.iter().find_map(|c| c.mixed_at.clone()).or_else(|| {
            (alloc.end_mixed || alloc.mixed.iter().any(|m| *m)).then(|| main.tx_hash.clone())
        });
        if let Some(i) = self.keys[key].rest_lead {
            self.leads[i].amount = amount;
            self.leads[i].seed_equivalent = equiv;
            self.leads[i].certain = certain;
            self.note_mixing(i, mixed_in);
            return;
        }
        if amount == 0 && equiv == 0 {
            return;
        }
        let claim = match &mixed_in {
            None => Claim::Fact,
            Some(m) => Claim::Inference {
                heuristic: format!("allocation.{}", self.config.rule.as_str()),
                confidence: Confidence::Medium,
                evidence: vec![format!(
                    "the traced funds were mixed with other funds (in or after transaction {m}); the amount still held is their share under the {} rule",
                    self.config.rule.as_str()
                )],
            },
        };
        self.leads.push(AccountLead {
            kind: LeadKind::AtRest,
            title: match self.config.as_of_height {
                Some(h) => format!("Funds at rest (still held as of block {h})"),
                None => "Funds at rest (still held)".into(),
            },
            category: None,
            address: Some(key.0.clone()),
            via: main.from.clone(),
            tx_hash: Some(main.tx_hash.clone()),
            asset: asset.clone(),
            amount,
            seed_equivalent: equiv,
            certain,
            first_time: main.time,
            hops: main.hop,
            confidence: claim.confidence(),
            claim,
            path: main.path.clone(),
            mixed_in,
        });
        let i = self.leads.len() - 1;
        self.keys.get_mut(key).expect("known").rest_lead = Some(i);
    }

    /// Follows the traced part of one outgoing transfer: to its recipient, or through a swap.
    #[allow(clippy::too_many_arguments)]
    async fn emit_out(
        &mut self,
        key: &Key,
        asset: &Asset,
        event: &HEvent,
        to: &Address,
        (amount, equiv, certain): (u128, u128, u128),
        main: &Colour,
        mixed_at: Option<String>,
    ) {
        let hop = main.hop + 1;
        let mut path = main.path.clone();
        if path.last() != Some(&event.tx_hash) {
            path.push(event.tx_hash.clone());
        }
        if equiv < self.min_amount {
            self.stats.below_threshold += equiv;
            self.small.push(AccountSmallBranch {
                tx_hash: event.tx_hash.clone(),
                from: key.0.clone(),
                to: to.clone(),
                asset: asset.clone(),
                amount,
                seed_equivalent: equiv,
                hop,
                mixed_in: mixed_at.clone(),
            });
            return;
        }
        // A swap: sent to a contract that paid this address another asset in the same tx.
        // Not at a labelled endpoint other than a DEX or DeFi protocol (a bridge, mixer or
        // exchange contract ends the trace even if something came back).
        let ends_here = self.labels.lookup(to).is_some_and(|l| {
            self.stops_at(&l) && !matches!(l.category, EntityCategory::Dex | EntityCategory::Defi)
        });
        if !ends_here
            && let Ok(Some(s)) = self.summary(to).await
            && s.is_contract
            && !contract_wallet(&s)
            && let Ok(tx) = self.tx(&event.tx_hash).await
        {
            let address = &key.0;
            let sent: u128 = tx
                .transfers
                .iter()
                .filter(|t| &t.from == address && t.asset == *asset)
                .map(|t| t.amount.raw)
                .sum::<u128>()
                .max(event.amount);
            let received: Vec<_> = tx
                .transfers
                .iter()
                .filter(|t| &t.to == address && t.asset != *asset && t.amount.raw > 0)
                .cloned()
                .collect();
            if !received.is_empty() {
                self.stats.swaps += 1;
                let via = self
                    .labels
                    .lookup(to)
                    .map(|l| label_title(&l))
                    .or_else(|| s.contract_name.clone())
                    .unwrap_or_else(|| format!("contract {to}"));
                let mixed = mixed_at.or_else(|| Some(event.tx_hash.clone()));
                let swap_via = SwapVia {
                    contract: to.clone(),
                    name: self
                        .labels
                        .lookup(to)
                        .map(|l| label_title(&l))
                        .or_else(|| s.contract_name.clone()),
                };
                self.flows.push(AccountFlow {
                    tx_hash: event.tx_hash.clone(),
                    hop,
                    time: Some(event.time),
                    from: address.clone(),
                    to: to.clone(),
                    asset: asset.clone(),
                    amount,
                    transfer_amount: event.amount,
                    seed_equivalent: equiv,
                    certain,
                    role: AccountFlowRole::Payment,
                    note: Some(format!("swapped via {via}")),
                    mixed_in: mixed.clone(),
                    swap: Some(swap_via.clone()),
                });
                let shares = apportion(equiv, &vec![1; received.len()]);
                for (r, share) in received.iter().zip(shares) {
                    let got = mul_div(r.amount.raw, amount, sent);
                    self.flows.push(AccountFlow {
                        tx_hash: event.tx_hash.clone(),
                        hop,
                        time: Some(event.time),
                        from: r.from.clone(),
                        to: address.clone(),
                        asset: r.asset.clone(),
                        amount: got,
                        transfer_amount: r.amount.raw,
                        seed_equivalent: share,
                        // What came back is an allocation (ADR-0012).
                        certain: 0,
                        role: AccountFlowRole::Swap,
                        note: Some(format!(
                            "{} {} swapped for {} via {via}: the traced share of what was sent, applied to what came back",
                            asset.symbol, "funds", r.asset.symbol
                        )),
                        mixed_in: mixed.clone(),
                        swap: Some(swap_via.clone()),
                    });
                    self.add_colour(
                        (address.clone(), r.asset.contract.clone()),
                        &r.asset,
                        Colour {
                            pos: r.position(),
                            tx_hash: r.tx_hash.clone(),
                            from: Some(r.from.clone()),
                            time: Some(r.time),
                            amount: got,
                            equiv: share,
                            certain: 0,
                            hop,
                            path: path.clone(),
                            mixed_at: mixed.clone(),
                        },
                    );
                }
                return;
            }
        }
        self.flows.push(AccountFlow {
            tx_hash: event.tx_hash.clone(),
            hop,
            time: Some(event.time),
            from: key.0.clone(),
            to: to.clone(),
            asset: asset.clone(),
            amount,
            transfer_amount: event.amount,
            seed_equivalent: equiv,
            certain,
            role: AccountFlowRole::Payment,
            note: None,
            mixed_in: mixed_at.clone(),
            swap: None,
        });
        self.add_colour(
            (to.clone(), key.1.clone()),
            asset,
            Colour {
                pos: event.pos,
                tx_hash: event.tx_hash.clone(),
                from: Some(key.0.clone()),
                time: Some(event.time),
                amount,
                equiv,
                certain,
                hop,
                path,
                mixed_at,
            },
        );
    }

    // ---- backward -------------------------------------------------------------------------

    async fn backward(&mut self, key: &Key) {
        if self.keys[key].swap {
            self.backward_swap(key).await;
        }
        if self.keys[key].terminal.is_some() {
            self.terminate(key, Terminate::Absorb);
            return;
        }
        if !self.keys[key].decided {
            self.keys.get_mut(key).expect("known").decided = true;
            if let Some(end) = self.classify(key, false).await {
                // A contract (or service) that paid the traced funds in a swap: traced back
                // through what the recipient gave for them in the same transaction. What it
                // paid otherwise ends there.
                if matches!(end, Terminate::Endpoint { .. }) && self.backward_swap(key).await {
                    self.keys.get_mut(key).expect("known").swap = true;
                }
                self.terminate(key, end);
                return;
            }
        }
        let max_hops = self.config.max_hops;
        if self.keys[key].targets.values().all(|c| c.hop >= max_hops) {
            self.terminate(key, Terminate::Unexplored(StopReason::HopLimit));
            return;
        }
        if !self.ensure_history(key, false).await {
            return;
        }
        let asset = self.key_asset(key);
        let history = self.keys[key].history.clone().unwrap_or_default();
        // Every inflow is its own colour; the replay splits each outflow by where it came from.
        let inflows: Vec<usize> = history
            .iter()
            .enumerate()
            .filter(|(_, e)| matches!(e.kind, HKind::In(_)))
            .map(|(i, _)| i)
            .collect();
        let colour_of: HashMap<usize, usize> =
            inflows.iter().enumerate().map(|(c, i)| (*i, c)).collect();
        let events: Vec<Event> = history
            .iter()
            .enumerate()
            .map(|(i, e)| match e.kind {
                HKind::In(_) => Event::In {
                    amount: e.amount,
                    colour: colour_of.get(&i).copied(),
                },
                _ => Event::Out { amount: e.amount },
            })
            .collect();
        let alloc = allocate(&events, inflows.len(), self.config.rule);
        // Per source inflow (lazily): the least of each outflow that came from it, whatever
        // the rule.
        let mut from_source: HashMap<usize, Vec<u128>> = HashMap::new();
        let mut least_from = |c: usize, ei: usize| -> u128 {
            from_source.entry(c).or_insert_with(|| {
                lower_bounds(
                    &events
                        .iter()
                        .map(|e| match *e {
                            Event::In { amount, colour } if colour == Some(c) => Bound::In {
                                sure: amount,
                                other: 0,
                            },
                            Event::In { amount, .. } => Bound::In {
                                sure: 0,
                                other: amount,
                            },
                            Event::Out { amount } => Bound::Out { amount },
                        })
                        .collect::<Vec<_>>(),
                )
            })[ei]
        };
        let targets: Vec<Colour> = self.keys[key].targets.values().cloned().collect();
        for target in targets {
            if target.hop >= max_hops {
                continue;
            }
            let (done_a, done_e) = self.keys[key]
                .emitted
                .get(&target.pos)
                .copied()
                .unwrap_or_default();
            let (da, de) = (
                target.amount.saturating_sub(done_a),
                target.equiv.saturating_sub(done_e),
            );
            if da == 0 && de == 0 {
                continue;
            }
            let done_c = self.keys[key]
                .emitted_certain
                .get(&target.pos)
                .copied()
                .unwrap_or_default();
            let dc = target.certain.saturating_sub(done_c).min(da);
            let st = self.keys.get_mut(key).expect("known");
            st.emitted.insert(target.pos, (target.amount, target.equiv));
            st.emitted_certain.insert(target.pos, done_c + dc);
            let Some(ei) = find_event(
                &history,
                false,
                &target.tx_hash,
                &target.pos,
                target.from.as_ref(),
                0,
                &[],
            ) else {
                self.unexplained(
                    key,
                    &asset,
                    &target,
                    da,
                    de,
                    "the transfer is not in the sender's history",
                );
                continue;
            };
            let parts = &alloc.parts[ei];
            let funded: u128 = parts.iter().map(|(_, a)| a).sum();
            let out_amount = history[ei].amount;
            // Part of the outflow came from credits the history does not show.
            let mut weights: Vec<u128> = parts.iter().map(|(_, a)| *a).collect();
            weights.push(out_amount.saturating_sub(funded));
            let amounts = apportion(da, &weights);
            let equivs = apportion(de, &weights);
            let mixed = alloc.mixed[ei] || parts.len() > 1;
            for (j, (c, _)) in parts.iter().enumerate() {
                if amounts[j] == 0 && equivs[j] == 0 {
                    continue;
                }
                let e = &history[inflows[*c]];
                let HKind::In(from) = &e.kind else { continue };
                let hop = target.hop + 1;
                let mut path = target.path.clone();
                if path.last() != Some(&e.tx_hash) {
                    path.push(e.tx_hash.clone());
                }
                let mixed_at = target
                    .mixed_at
                    .clone()
                    .or_else(|| mixed.then(|| history[ei].tx_hash.clone()));
                // Of the sure part of the outflow, at least what the source must have paid
                // into it beyond the rest of the outflow came from this source.
                let certain = (dc + least_from(*c, ei))
                    .saturating_sub(out_amount)
                    .min(amounts[j]);
                if equivs[j] < self.min_amount {
                    self.stats.below_threshold += equivs[j];
                    self.small.push(AccountSmallBranch {
                        tx_hash: e.tx_hash.clone(),
                        from: from.clone(),
                        to: key.0.clone(),
                        asset: asset.clone(),
                        amount: amounts[j],
                        seed_equivalent: equivs[j],
                        hop,
                        mixed_in: mixed_at.clone(),
                    });
                    continue;
                }
                self.flows.push(AccountFlow {
                    tx_hash: e.tx_hash.clone(),
                    hop,
                    time: Some(e.time),
                    from: from.clone(),
                    to: key.0.clone(),
                    asset: asset.clone(),
                    amount: amounts[j],
                    transfer_amount: e.amount,
                    seed_equivalent: equivs[j],
                    certain,
                    role: AccountFlowRole::Source,
                    note: None,
                    mixed_in: mixed_at.clone(),
                    swap: None,
                });
                self.add_target(
                    (from.clone(), key.1.clone()),
                    &asset,
                    Colour {
                        pos: e.pos,
                        tx_hash: e.tx_hash.clone(),
                        from: Some(key.0.clone()),
                        time: Some(e.time),
                        amount: amounts[j],
                        equiv: equivs[j],
                        certain,
                        hop,
                        path,
                        mixed_at,
                    },
                );
            }
            let k = parts.len();
            if amounts[k] > 0 || equivs[k] > 0 {
                self.stats.shortfalls += 1;
                self.unexplained(
                    key,
                    &asset,
                    &target,
                    amounts[k],
                    equivs[k],
                    "credited without a transfer the history shows (rewards, withdrawals or other credits)",
                );
            }
        }
    }

    /// Backward through a swap: the contract paid the recipient, who gave another asset to
    /// a contract in the same transaction. Returns whether any traced payment was a swap
    /// (those are marked as traced back; the others are left to end at the key).
    async fn backward_swap(&mut self, key: &Key) -> bool {
        let asset = self.key_asset(key);
        let targets: Vec<Colour> = self.keys[key].targets.values().cloned().collect();
        let mut handled = false;
        for target in targets {
            let (done_a, done_e) = self.keys[key]
                .emitted
                .get(&target.pos)
                .copied()
                .unwrap_or_default();
            if target.amount <= done_a && target.equiv <= done_e {
                continue;
            }
            let Some(recipient) = target.from.clone() else {
                continue;
            };
            let Ok(tx) = self.tx(&target.tx_hash).await else {
                continue;
            };
            let gave: Vec<_> = tx
                .transfers
                .iter()
                .filter(|t| t.from == recipient && t.asset != asset && t.amount.raw > 0)
                .cloned()
                .collect();
            if gave.is_empty() {
                continue;
            }
            handled = true;
            self.stats.swaps += 1;
            self.keys
                .get_mut(key)
                .expect("known")
                .emitted
                .insert(target.pos, (target.amount, target.equiv));
            let target = Colour {
                amount: target.amount.saturating_sub(done_a),
                equiv: target.equiv.saturating_sub(done_e),
                ..target
            };
            let received: u128 = tx
                .transfers
                .iter()
                .filter(|t| t.to == recipient && t.asset == asset)
                .map(|t| t.amount.raw)
                .sum::<u128>()
                .max(target.amount);
            let shares = apportion(target.equiv, &vec![1; gave.len()]);
            for (g, share) in gave.iter().zip(shares) {
                let amount = mul_div(g.amount.raw, target.amount, received);
                let mixed_at = target.mixed_at.clone().or_else(|| Some(tx.hash.clone()));
                self.flows.push(AccountFlow {
                    tx_hash: tx.hash.clone(),
                    hop: target.hop,
                    time: Some(g.time),
                    from: g.from.clone(),
                    to: g.to.clone(),
                    asset: g.asset.clone(),
                    amount,
                    transfer_amount: g.amount.raw,
                    seed_equivalent: share,
                    certain: 0,
                    role: AccountFlowRole::Swap,
                    note: Some(format!(
                        "{} came out of a swap: traced back through the {} given for it",
                        asset.symbol, g.asset.symbol
                    )),
                    mixed_in: mixed_at.clone(),
                    swap: Some(SwapVia {
                        contract: g.to.clone(),
                        name: self
                            .labels
                            .lookup(&g.to)
                            .map(|l| label_title(&l))
                            .or_else(|| {
                                self.summaries
                                    .get(&g.to)
                                    .and_then(|s| s.as_ref().ok())
                                    .and_then(|s| s.contract_name.clone())
                            }),
                    }),
                });
                self.add_target(
                    (recipient.clone(), g.asset.contract.clone()),
                    &g.asset,
                    Colour {
                        pos: g.position(),
                        tx_hash: g.tx_hash.clone(),
                        from: Some(g.to.clone()),
                        time: Some(g.time),
                        amount,
                        equiv: share,
                        certain: 0,
                        hop: target.hop,
                        path: target.path.clone(),
                        mixed_at,
                    },
                );
            }
        }
        handled
    }

    /// Backward: traced funds whose origin is not a transfer.
    fn unexplained(
        &mut self,
        key: &Key,
        asset: &Asset,
        target: &Colour,
        amount: u128,
        equiv: u128,
        why: &str,
    ) {
        self.leads.push(AccountLead {
            kind: LeadKind::Mined,
            title: "Credited without a transfer".into(),
            category: None,
            address: Some(key.0.clone()),
            via: target.from.clone(),
            tx_hash: Some(target.tx_hash.clone()),
            asset: asset.clone(),
            amount,
            seed_equivalent: equiv,
            certain: 0,
            first_time: target.time,
            hops: target.hop,
            confidence: Confidence::Medium,
            claim: Claim::Inference {
                heuristic: "account.unexplained_credit".into(),
                confidence: Confidence::Medium,
                evidence: vec![why.to_string()],
            },
            path: target.path.clone(),
            mixed_in: target.mixed_at.clone(),
        });
    }

    /// Sums leads that stand for the same thing (one per key already) and drops swaps' lead
    /// placeholders.
    fn finish(&mut self) {
        let max_hops = self.config.max_hops;
        if self.config.direction == Direction::Backward {
            // Targets at the hop limit on keys that were otherwise followed.
            let keys: Vec<Key> = self.order.clone();
            for key in keys {
                let st = &self.keys[&key];
                if st.terminal.is_some() {
                    continue;
                }
                let parked: Vec<Colour> = st
                    .targets
                    .values()
                    .filter(|c| c.hop >= max_hops)
                    .cloned()
                    .collect();
                if parked.is_empty() {
                    continue;
                }
                let asset = self.key_asset(&key);
                let amount: u128 = parked.iter().map(|c| c.amount).sum();
                let equiv: u128 = parked.iter().map(|c| c.equiv).sum();
                let certain: u128 = parked.iter().map(|c| c.certain).sum();
                let main = parked
                    .iter()
                    .min_by_key(|c| c.hop)
                    .expect("non-empty")
                    .clone();
                let mixed_in = parked.iter().find_map(|c| c.mixed_at.clone());
                let claim = amount_claim(&mixed_in, self.config.rule);
                self.leads.push(AccountLead {
                    kind: LeadKind::Unexplored {
                        stop: StopReason::HopLimit,
                    },
                    title: "Not followed: hop limit reached".into(),
                    category: None,
                    address: Some(key.0.clone()),
                    via: main.from.clone(),
                    tx_hash: Some(main.tx_hash.clone()),
                    asset,
                    amount,
                    seed_equivalent: equiv,
                    certain,
                    first_time: main.time,
                    hops: main.hop,
                    confidence: claim.confidence(),
                    claim,
                    path: main.path.clone(),
                    mixed_in,
                });
            }
        }
        self.leads.retain(|l| l.amount > 0 || l.seed_equivalent > 0);
        for l in &mut self.leads {
            l.certain = l.certain.min(l.amount);
            // Mixed only with a little of other funds (dust): the whole amount is traced
            // funds whatever the rule, so it is an on-chain fact after all. Identifications
            // keep their own claim.
            if l.amount > 0
                && l.certain == l.amount
                && matches!(l.kind, LeadKind::AtRest | LeadKind::Unexplored { .. })
                && matches!(&l.claim, Claim::Inference { heuristic, .. } if heuristic.starts_with("allocation."))
            {
                l.claim = Claim::Fact;
                l.confidence = Confidence::Certain;
            }
        }
        self.leads.sort_by(|a, b| {
            b.seed_equivalent
                .cmp(&a.seed_equivalent)
                .then(a.hops.cmp(&b.hops))
        });
    }
}

/// How a key ends.
enum Terminate {
    Endpoint {
        title: String,
        category: EntityCategory,
        claim: Claim,
    },
    /// Backward: where funds were created (newly issued tokens).
    Origin {
        title: String,
        claim: Claim,
    },
    /// Forward: funds destroyed (sent to the zero address). A fact; nobody holds them.
    Burned {
        title: String,
    },
    Unexplored(StopReason),
    /// More funds reached a key that already ended: add them to its lead.
    Absorb,
}

/// The claim about an amount on a branch not followed: a fact unless the funds were mixed.
fn amount_claim(mixed_in: &Option<String>, rule: AllocationRule) -> Claim {
    match mixed_in {
        None => Claim::Fact,
        Some(m) => Claim::Inference {
            heuristic: format!("allocation.{}", rule.as_str()),
            confidence: Confidence::Medium,
            evidence: vec![format!(
                "the traced funds were mixed with other funds in or after transaction {m}; amounts are their share under the {} rule",
                rule.as_str()
            )],
        },
    }
}

fn contract_endpoint(s: &AccountSummary) -> Terminate {
    let mut evidence = vec![
        "the address holds contract code: funds sent to it are pooled by the contract".to_string(),
    ];
    if let Some(n) = &s.contract_name {
        evidence.push(format!("verified contract name: {n}"));
    }
    Terminate::Endpoint {
        title: match &s.contract_name {
            Some(n) => format!("Sent to a contract: {n} (not identified)"),
            None => "Sent to a contract (not identified)".to_string(),
        },
        category: EntityCategory::UnknownService,
        claim: Claim::Inference {
            heuristic: "account.contract".into(),
            confidence: Confidence::High,
            evidence,
        },
    }
}
