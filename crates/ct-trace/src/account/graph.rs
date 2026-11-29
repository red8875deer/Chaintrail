//! An account-chain trace as a graph, for the interactive view (like `crate::graph`).
//!
//! Nodes are addresses; edges are traced value moving between them in one transaction, in
//! the edge's own asset. Every amount is a decimal string; `seed_equivalent` puts flows in
//! different assets (after swaps) on one scale for line widths and shares.

use std::collections::HashMap;

use ct_core::{Asset, Claim, Confidence, EntityCategory};
use serde::{Deserialize, Serialize};

use super::report::{AccountFlowRole, AccountLead, AccountTraceReport, SwapVia, units};
use crate::graph::short_address;
use crate::report::{Direction, LeadKind};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountNodeLead {
    /// Index into the report's leads (the main lead here: an endpoint, else the largest).
    pub index: usize,
    pub kind: LeadKind,
    pub title: String,
    pub confidence: Confidence,
    /// Seed-asset equivalent of every lead at this node.
    #[serde(with = "units")]
    pub seed_equivalent: u128,
    /// Other leads at the same node.
    pub others: Vec<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountGraphNode {
    pub id: String,
    pub address: String,
    pub label: String,
    pub seed: bool,
    pub hop: u32,
    pub entity: Option<String>,
    pub category: Option<EntityCategory>,
    pub confidence: Option<Confidence>,
    pub lead: Option<AccountNodeLead>,
    /// Traced value in and out, as seed-asset equivalents.
    #[serde(with = "units")]
    pub equiv_in: u128,
    #[serde(with = "units")]
    pub equiv_out: u128,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountGraphEdge {
    pub id: String,
    pub source: String,
    pub target: String,
    pub tx_hash: String,
    pub hop: u32,
    pub time: Option<u64>,
    pub asset: Asset,
    /// Traced amount in the edge's asset (all flows of one transaction between the pair).
    #[serde(with = "units")]
    pub amount: u128,
    #[serde(with = "units")]
    pub seed_equivalent: u128,
    /// Part of `amount` that is traced funds whatever the rule (see `AccountLead::certain`).
    #[serde(with = "units", default)]
    pub certain: u128,
    pub role: AccountFlowRole,
    pub note: Option<String>,
    pub mixed_in: Option<String>,
    /// The contract of a swap (see [`AccountFlow::swap`]).
    #[serde(default)]
    pub swap: Option<SwapVia>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccountGraphView {
    pub nodes: Vec<AccountGraphNode>,
    pub edges: Vec<AccountGraphEdge>,
}

fn named(lead: &AccountLead) -> bool {
    matches!(
        lead.kind,
        LeadKind::Endpoint | LeadKind::Mined | LeadKind::Burned
    )
}

pub fn build(report: &AccountTraceReport) -> AccountGraphView {
    let mut nodes: Vec<AccountGraphNode> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut node = |id: &str, hop: u32, nodes: &mut Vec<AccountGraphNode>| -> usize {
        match index.get(id) {
            Some(&i) => {
                nodes[i].hop = nodes[i].hop.min(hop);
                i
            }
            None => {
                nodes.push(AccountGraphNode {
                    id: id.to_string(),
                    address: id.to_string(),
                    label: short_address(id),
                    seed: false,
                    hop,
                    entity: None,
                    category: None,
                    confidence: None,
                    lead: None,
                    equiv_in: 0,
                    equiv_out: 0,
                });
                index.insert(id.to_string(), nodes.len() - 1);
                nodes.len() - 1
            }
        }
    };
    let forward = report.direction == Direction::Forward;
    // Edges: one per transaction, pair, asset and role.
    let mut edges: Vec<AccountGraphEdge> = Vec::new();
    let mut edge_index: HashMap<String, usize> = HashMap::new();
    for f in &report.flows {
        let (s, t) = (f.from.to_string(), f.to.to_string());
        let (hs, ht) = if forward {
            (f.hop.saturating_sub(1), f.hop)
        } else {
            (f.hop, f.hop.saturating_sub(1))
        };
        let si = node(&s, hs, &mut nodes);
        let ti = node(&t, ht, &mut nodes);
        nodes[si].equiv_out += f.seed_equivalent;
        nodes[ti].equiv_in += f.seed_equivalent;
        let role = match f.role {
            AccountFlowRole::Payment => "payment",
            AccountFlowRole::Swap => "swap",
            AccountFlowRole::Source => "source",
        };
        let id = format!(
            "{}|{s}|{t}|{}|{role}",
            f.tx_hash,
            f.asset
                .contract
                .as_ref()
                .map(|c| c.to_string())
                .unwrap_or_default()
        );
        match edge_index.get(&id) {
            Some(&i) => {
                edges[i].amount += f.amount;
                edges[i].seed_equivalent += f.seed_equivalent;
                edges[i].certain += f.certain;
                if edges[i].mixed_in.is_none() {
                    edges[i].mixed_in = f.mixed_in.clone();
                }
            }
            None => {
                edges.push(AccountGraphEdge {
                    id: id.clone(),
                    source: s,
                    target: t,
                    tx_hash: f.tx_hash.clone(),
                    hop: f.hop,
                    time: f.time,
                    asset: f.asset.clone(),
                    amount: f.amount,
                    seed_equivalent: f.seed_equivalent,
                    certain: f.certain,
                    role: f.role.clone(),
                    note: f.note.clone(),
                    mixed_in: f.mixed_in.clone(),
                    swap: f.swap.clone(),
                });
                edge_index.insert(id, edges.len() - 1);
            }
        }
    }
    // Leads on their nodes.
    for (i, lead) in report.leads.iter().enumerate() {
        let Some(a) = &lead.address else { continue };
        let id = a.to_string();
        let n = node(&id, lead.hops, &mut nodes);
        let node = &mut nodes[n];
        if named(lead) {
            node.entity = Some(lead.title.clone());
            node.category = lead.category;
            node.confidence = Some(lead.confidence);
            node.label = lead
                .title
                .split(':')
                .next()
                .unwrap_or(&lead.title)
                .trim()
                .to_string();
        }
        node.lead = Some(match node.lead.take() {
            None => AccountNodeLead {
                index: i,
                kind: lead.kind.clone(),
                title: lead.title.clone(),
                confidence: lead.confidence,
                seed_equivalent: lead.seed_equivalent,
                others: Vec::new(),
            },
            Some(mut prev) => {
                let prev_lead = &report.leads[prev.index];
                if named(lead) && !named(prev_lead)
                    || (named(lead) == named(prev_lead)
                        && lead.seed_equivalent > prev_lead.seed_equivalent)
                {
                    let mut others = std::mem::take(&mut prev.others);
                    others.push(prev.index);
                    others.sort_unstable();
                    AccountNodeLead {
                        index: i,
                        kind: lead.kind.clone(),
                        title: lead.title.clone(),
                        confidence: lead.confidence,
                        seed_equivalent: prev.seed_equivalent + lead.seed_equivalent,
                        others,
                    }
                } else {
                    prev.others.push(i);
                    prev.others.sort_unstable();
                    prev.seed_equivalent += lead.seed_equivalent;
                    prev
                }
            }
        });
        if matches!(lead.kind, LeadKind::AtRest) && node.confidence.is_none() {
            node.confidence = Some(Claim::Fact.confidence());
        }
    }
    // The start: the seed recipient (forward) or the seed sender (backward), as the report
    // records them (a backward trace's first flow can be a swap through a contract).
    let start_id = if forward {
        report.seed_to.to_string()
    } else {
        report.seed_from.to_string()
    };
    let n = node(&start_id, 0, &mut nodes);
    nodes[n].seed = true;
    for seen in &report.labels_seen {
        if let Some(&i) = index.get(&seen.address.to_string()) {
            let n = &mut nodes[i];
            if n.entity.is_none() {
                n.entity = Some(seen.entity.clone());
                n.category = Some(seen.category);
                n.confidence = Some(seen.claim.confidence());
                n.label = seen.entity.clone();
            }
        }
    }
    AccountGraphView { nodes, edges }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::testing::{MemoryAccount, atx, eth, hash, token};
    use crate::account::{AccountSeed, AccountTraceConfig, trace_account};
    use crate::labels::NoLabels;

    #[tokio::test]
    async fn every_flow_and_lead_is_drawn() {
        let tok = token(500);
        let p = MemoryAccount::new([
            atx(1, 100, 0, &eth(1), 0, &[(eth(1), eth(2), tok.clone(), 100)]),
            atx(2, 101, 0, &eth(2), 0, &[(eth(2), eth(3), tok.clone(), 60)]),
            atx(3, 102, 0, &eth(2), 0, &[(eth(2), eth(4), tok.clone(), 40)]),
        ]);
        let r = trace_account(
            &p,
            &NoLabels,
            AccountSeed {
                tx_hash: hash(1),
                to: eth(2),
                token: Some(eth(500)),
            },
            AccountTraceConfig {
                min_amount: Some(1),
                ..Default::default()
            },
            &mut |_| {},
        )
        .await
        .unwrap();
        let g = build(&r);
        assert_eq!(g.edges.len(), 2);
        assert_eq!(g.nodes.len(), 3);
        let start = g.nodes.iter().find(|n| n.seed).unwrap();
        assert_eq!(start.address, eth(2).to_string());
        assert_eq!(start.equiv_out, 100);
        assert!(g.nodes.iter().filter(|n| n.lead.is_some()).count() == 2);
        let json = serde_json::to_string(&g).unwrap();
        assert!(json.contains("\"seed_equivalent\":\"60\""), "{json}");
    }
}
