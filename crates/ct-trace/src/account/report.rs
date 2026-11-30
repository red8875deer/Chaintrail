//! Account-chain trace configuration and results (ADR-0012).
//!
//! The same concepts as a Bitcoin report: leads, flows, labels passed, accounting. Every
//! amount is in base units of its asset and written in JSON as a decimal string (wei do not
//! fit a JavaScript number). After a swap the traced value is in another asset, so every
//! lead also says how much of the seed amount it stands for (`seed_equivalent`): those add
//! up to the seed amount with fees and small branches.

use ct_core::{Address, Asset, Chain, Claim, Confidence, EntityCategory};
use serde::{Deserialize, Serialize};

use super::allocate::AllocationRule;
use crate::report::{Direction, LabelSeen, LeadKind};

/// `u128` as a decimal string in JSON.
pub mod units {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &u128, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&v.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u128, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Either {
            S(String),
            N(u64),
        }
        match Either::deserialize(d)? {
            Either::S(s) => s.parse().map_err(serde::de::Error::custom),
            Either::N(n) => Ok(n as u128),
        }
    }

    pub mod option {
        use serde::{Deserialize, Deserializer, Serializer};

        pub fn serialize<S: Serializer>(v: &Option<u128>, s: S) -> Result<S::Ok, S::Error> {
            match v {
                Some(v) => s.serialize_str(&v.to_string()),
                None => s.serialize_none(),
            }
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u128>, D::Error> {
            let v: Option<String> = Option::deserialize(d)?;
            v.map(|s| s.parse().map_err(serde::de::Error::custom))
                .transpose()
        }
    }
}

/// Where an account trace starts: what one transaction paid one address in one asset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSeed {
    pub tx_hash: String,
    /// The recipient whose funds are followed (forward) or traced back (backward).
    pub to: Address,
    /// Token contract; `None` for the native coin.
    pub token: Option<Address>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountTraceConfig {
    pub direction: Direction,
    /// Maximum transfers between the seed and a lead.
    pub max_hops: u32,
    /// Maximum addresses whose history is read (each is one or more requests).
    pub max_addresses: u32,
    /// Movements read of one address's history at most; an address with more is a likely
    /// service (busy wallet) and is not followed.
    pub max_history: u32,
    /// Branches worth less than this much of the seed asset are not followed. `None`: 0.1%
    /// of the seed amount.
    #[serde(with = "units::option", default)]
    pub min_amount: Option<u128>,
    /// How traced funds are allocated in addresses that also hold other funds.
    #[serde(default)]
    pub rule: AllocationRule,
    /// Look up addresses the funds reach (contract or not, activity).
    pub check_addresses: bool,
    pub stop_confidence: Confidence,
    /// Continue an earlier trace: follow only this much of the seed transfer.
    #[serde(with = "units::option", default)]
    pub seed_share: Option<u128>,
    /// Continue an earlier trace whose funds were already mixed in this transaction.
    #[serde(default)]
    pub mixed_in: Option<String>,
    /// Continue an earlier trace: the chain of earlier seeds, for the record.
    #[serde(default)]
    pub continued_from: Option<String>,
    /// Trace as the chain stood at this block (a saved trace re-run at its recorded tip):
    /// movements in later blocks are left out of every history, so funds moved after it
    /// are still held. The seed must be at or below it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of_height: Option<u64>,
}

impl Default for AccountTraceConfig {
    fn default() -> Self {
        AccountTraceConfig {
            direction: Direction::Forward,
            max_hops: 8,
            max_addresses: 60,
            max_history: 2_000,
            min_amount: None,
            rule: AllocationRule::ProRata,
            check_addresses: true,
            stop_confidence: Confidence::Medium,
            seed_share: None,
            mixed_in: None,
            continued_from: None,
            as_of_height: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountLead {
    pub kind: LeadKind,
    pub title: String,
    pub category: Option<EntityCategory>,
    pub address: Option<Address>,
    /// The traced address next to this lead on the path (graph drawing).
    #[serde(default)]
    pub via: Option<Address>,
    /// The transfer's transaction that reached the lead (on its first route).
    pub tx_hash: Option<String>,
    pub asset: Asset,
    /// Traced amount in base units of `asset`.
    #[serde(with = "units")]
    pub amount: u128,
    /// How much of the seed amount this lead stands for (in base units of the seed asset);
    /// equal to `amount` unless the funds were swapped on the way.
    #[serde(with = "units")]
    pub seed_equivalent: u128,
    /// How much of `amount` is traced funds whatever the allocation rule: the
    /// rule-independent lower bound (TRACING.md §5). Equal to `amount` when the funds were
    /// never mixed, or mixed only with funds too small to have replaced them (dust); 0 after
    /// a swap. Missing in reports from before it existed: 0.
    #[serde(with = "units", default)]
    pub certain: u128,
    pub first_time: Option<u64>,
    pub hops: u32,
    pub confidence: Confidence,
    pub claim: Claim,
    /// Transactions from the seed to the lead (first route found).
    pub path: Vec<String>,
    /// Transaction where the traced funds on the way were first mixed with other funds (or
    /// swapped): from there on amounts are allocations under the trace's rule.
    #[serde(default)]
    pub mixed_in: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum AccountFlowRole {
    /// A transfer carrying traced funds.
    Payment,
    /// Traced funds exchanged for another asset in a swap (the flow is the received asset).
    Swap,
    /// Backward: a transfer that funded the traced funds.
    Source,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountFlow {
    pub tx_hash: String,
    pub hop: u32,
    pub time: Option<u64>,
    pub from: Address,
    pub to: Address,
    pub asset: Asset,
    /// Traced part of the transfer (base units of `asset`).
    #[serde(with = "units")]
    pub amount: u128,
    /// The whole transfer as on chain.
    #[serde(with = "units")]
    pub transfer_amount: u128,
    /// How much of the seed amount the traced part stands for (seed-asset units).
    #[serde(with = "units")]
    pub seed_equivalent: u128,
    /// Part of `amount` that is traced funds whatever the rule (see [`AccountLead::certain`]).
    #[serde(with = "units", default)]
    pub certain: u128,
    pub role: AccountFlowRole,
    pub note: Option<String>,
    #[serde(default)]
    pub mixed_in: Option<String>,
    /// Set on both sides of a swap: the contract that swapped (the payment into it and what
    /// came back, or what was given for it backward).
    #[serde(default)]
    pub swap: Option<SwapVia>,
}

/// The contract a swap went through.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwapVia {
    pub contract: Address,
    /// Its label, or its verified contract name, when known.
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccountTraceStats {
    /// Address histories read.
    pub histories: u32,
    /// History pages and transactions fetched.
    pub requests: u32,
    pub addresses_checked: u32,
    /// Traced value paid as transaction fees (seed-asset units).
    #[serde(with = "units")]
    pub fees: u128,
    /// Traced value in branches below the minimum (seed-asset units).
    #[serde(with = "units")]
    pub below_threshold: u128,
    /// Credits the outflows needed that the histories did not show (rewards, withdrawals):
    /// counted as untraced funds; listed so it is visible.
    pub shortfalls: u32,
    /// Allocation corrections that could not be taken back (a branch already followed got
    /// slightly less on a later replay): counted here so the accounting stays visible.
    #[serde(with = "units")]
    pub over_allocated: u128,
    pub budget_exhausted: bool,
    pub swaps: u32,
}

/// A branch smaller than the minimum, not followed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountSmallBranch {
    pub tx_hash: String,
    /// Sender and recipient of the transfer, in both directions (backward, `from` is the
    /// source the branch would continue to).
    pub from: Address,
    pub to: Address,
    pub asset: Asset,
    /// Traced share of the transfer, in `asset`.
    #[serde(with = "units")]
    pub amount: u128,
    /// The same share in the seed asset (what the accounting counts).
    #[serde(with = "units")]
    pub seed_equivalent: u128,
    pub hop: u32,
    /// Set when the share is an allocation (see [`AccountLead::mixed_in`]).
    pub mixed_in: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountTraceReport {
    pub chain: Chain,
    pub direction: Direction,
    /// "txhash → address (asset)".
    pub seed: String,
    pub seed_asset: Asset,
    #[serde(with = "units")]
    pub seed_amount: u128,
    /// The seed transfer as on chain: who sent it, when, and its whole amount (the traced
    /// `seed_amount` is less when continuing with a share).
    pub seed_tx: String,
    pub seed_from: Address,
    pub seed_to: Address,
    pub seed_time: Option<u64>,
    #[serde(with = "units")]
    pub seed_transfer_amount: u128,
    #[serde(with = "units")]
    pub min_amount: u128,
    pub config: AccountTraceConfig,
    pub allocation: String,
    pub leads: Vec<AccountLead>,
    pub flows: Vec<AccountFlow>,
    pub labels_seen: Vec<LabelSeen>,
    pub stats: AccountTraceStats,
    #[serde(default)]
    pub small_branches: Vec<AccountSmallBranch>,
}

impl AccountTraceReport {
    /// Seed-asset units accounted for: leads + fees + small branches (equal to the seed
    /// amount, plus `over_allocated` and except under the Poison rule).
    pub fn accounted(&self) -> u128 {
        self.leads.iter().map(|l| l.seed_equivalent).sum::<u128>()
            + self.stats.fees
            + self.stats.below_threshold
    }
}
