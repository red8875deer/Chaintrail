// One model of a trace for the graph, the leads and the details, whatever the chain.
//
// Bitcoin reports (`TraceView`, amounts in sats as numbers) and Ethereum/Tron reports
// (`AccountTraceView`, amounts as decimal strings of base units, several assets) are turned
// into a `Trace` with exact BigInt amounts. Every amount carries its asset, and every
// amount also has its *seed equivalent* (`equiv`: how much of the traced amount it stands
// for, in the seed asset): shares, sizes and "hide small flows" use the equivalent, labels
// use the amount in its own asset. For Bitcoin both are the same number of sats.
//
// Where the models differ it is explicit here:
// - Bitcoin has outputs (`vout`, coins, `seed_outputs`, change); account chains do not.
// - Account traces have assets and an allocation rule; after a swap the value continues in
//   another asset at the same address. A swap is drawn as its own node between the address
//   in the asset given and the same address in the asset received (so the graph stays a
//   left-to-right flow): "swapped 100,000 USDT for 33.3 ETH via …". An address that holds
//   traced funds in two assets is therefore two nodes (one per asset), as the engine
//   replays it per asset.
// - Backward account traces draw the traced payment itself (sender → recipient) at the
//   right end, so every source is linked to the start.

import type {
  AccountChain,
  AccountGraphEdge,
  AccountTraceView,
  Address,
  AllocationRule,
  Asset,
  Chain,
  Claim,
  Confidence,
  Direction,
  EntityCategory,
  FlowRole,
  GraphNode,
  LeadKind,
  NodeKind,
  TraceView,
} from "../api/types";
import { NATIVE } from "./assets";
import { formatUnitsShort, shortId } from "./format";
import { href } from "./route";

export interface MAsset {
  symbol: string;
  decimals: number;
  /** Token contract; null for the native coin. */
  contract: string | null;
}

export const BTC: MAsset = { symbol: "BTC", decimals: 8, contract: null };

/** How a transfer relates to the trace. `swap`: value exchanged into another asset; `seed`:
 * the traced payment itself (drawn at the end of backward account traces). */
export type MRole = FlowRole | { role: "swap" } | { role: "seed" };

export interface MNodeLead {
  /** Index into `Trace.leads` (the main lead here: an endpoint, else the largest). */
  index: number;
  kind: LeadKind;
  title: string;
  confidence: Confidence;
  /** Seed equivalent of every lead at this node. */
  equiv: bigint;
  /** Other leads at the same node. */
  others: number[];
}

export interface MSwap {
  txid: string;
  /** "Example DEX (DEX)" or a verified contract name, as the report names it. */
  via: string;
  /** Contracts the traced value went to and came from in the swap. */
  contracts: string[];
  gave: { asset: MAsset; amount: bigint }[];
  got: { asset: MAsset; amount: bigint }[];
}

export interface MNode {
  id: string;
  chain: Chain;
  kind: NodeKind | "swap";
  address: string | null;
  txid: string | null;
  label: string;
  seed: boolean;
  hop: number;
  entity: string | null;
  category: EntityCategory | null;
  confidence: Confidence | null;
  lead: MNodeLead | null;
  /** The node's asset; null for a swap (two assets). */
  asset: MAsset | null;
  /** Traced value in, out and ending here (leads), in the node's own asset. */
  amountIn: bigint;
  amountOut: bigint;
  leadAmount: bigint;
  /** The same as seed equivalents. */
  equivIn: bigint;
  equivOut: bigint;
  swap?: MSwap;
}

export interface MEdge {
  id: string;
  /** Node ids (graph). */
  source: string;
  target: string;
  /** Account chains: the addresses on chain (into a swap: the contract paid). */
  from?: string;
  to?: string;
  txid: string;
  hop: number;
  time: number | null;
  asset: MAsset;
  amount: bigint;
  equiv: bigint;
  /** Account chains: part of `amount` that is traced funds whatever the rule (null: not
   * known, Bitcoin or an older report). */
  certain?: bigint | null;
  role: MRole;
  peel: boolean;
  note: string | null;
  mixed_in: string | null;
}

export interface MLead {
  kind: LeadKind;
  title: string;
  category: EntityCategory | null;
  address: string | null;
  via: string | null;
  txid: string | null;
  /** Bitcoin: the output holding the funds when the lead is one coin. */
  vout?: number | null;
  mixed_in: string | null;
  asset: MAsset;
  amount: bigint;
  equiv: bigint;
  /** Account chains: part of `amount` that is traced funds whatever the allocation rule (the
   * rule-independent lower bound, TRACING.md §5); null when not known (Bitcoin, older
   * reports). */
  certain?: bigint | null;
  first_time: number | null;
  hops: number;
  confidence: Confidence;
  claim: Claim;
  path: string[];
}

export interface MFlow {
  txid: string;
  hop: number;
  time: number | null;
  from: string | null;
  to: string | null;
  /** Bitcoin coins (txid:vout) the funds moved from and to. */
  from_coin?: string | null;
  to_coin?: string | null;
  asset: MAsset;
  amount: bigint;
  equiv: bigint;
  /** Account chains: the whole transfer as on chain (the traced part is `amount`). */
  transfer: bigint | null;
  /** Account chains: part of `amount` that is traced funds whatever the rule. */
  certain?: bigint | null;
  role: MRole;
  peel: boolean;
  note: string | null;
  mixed_in: string | null;
}

export interface MSmallBranch {
  txid: string;
  /** Bitcoin: the coin's output (null backward). */
  vout: number | null;
  address: string | null;
  asset: MAsset;
  amount: bigint;
  hop: number;
  /** Unknown (null) for account traces: the report does not record it. */
  mixed_in: string | null;
}

export interface MLabelSeen {
  address: string;
  entity: string;
  category: EntityCategory;
  claim: Claim;
}

export interface Trace {
  chain: Chain;
  direction: Direction;
  /** As the report writes it ("txid:vout", "hash → address (USDT)"). */
  seed: string;
  seedAsset: MAsset;
  seedAmount: bigint;
  minAmount: bigint;
  /** The rule as the report names it ("pro-rata", "fifo", …). */
  allocation: string;
  rule: AllocationRule;
  leads: MLead[];
  flows: MFlow[];
  labelsSeen: MLabelSeen[];
  smallBranches: MSmallBranch[];
  fees: bigint;
  belowThreshold: bigint;
  /** Account replay corrections counted twice (TRACING.md §4); 0 for Bitcoin. */
  overAllocated: bigint;
  config: {
    maxHops: number;
    checkAddresses: boolean;
    seedShare: bigint | null;
    mixedIn: string | null;
    continuedFrom: string | null;
  };
  graph: { nodes: MNode[]; edges: MEdge[] };
  generatedAt?: number;
  source: { kind: "bitcoin"; view: TraceView } | { kind: "account"; view: AccountTraceView };
}

// ---- Bitcoin -------------------------------------------------------------------------------

const big = (n: number | string | null | undefined): bigint => BigInt(n ?? 0);

export function fromBtc(view: TraceView): Trace {
  const r = view.report;
  const leads: MLead[] = r.leads.map((l) => ({
    kind: l.kind,
    title: l.title,
    category: l.category,
    address: l.address?.value ?? null,
    via: l.via?.value ?? null,
    txid: l.txid,
    vout: l.vout,
    mixed_in: l.mixed_in ?? null,
    asset: BTC,
    amount: big(l.amount),
    equiv: big(l.amount),
    first_time: l.first_time,
    hops: l.hops,
    confidence: l.confidence,
    claim: l.claim,
    path: l.path,
  }));
  const node = (n: GraphNode): MNode => ({
    id: n.id,
    chain: "bitcoin",
    kind: n.kind,
    address: n.address,
    txid: n.txid,
    label: n.label,
    seed: n.seed,
    hop: n.hop,
    entity: n.entity,
    category: n.category,
    confidence: n.confidence,
    lead: n.lead
      ? {
          index: n.lead.index,
          kind: n.lead.kind,
          title: n.lead.title,
          confidence: n.lead.confidence,
          equiv: big(n.lead.amount),
          others: n.lead.others,
        }
      : null,
    asset: BTC,
    amountIn: big(n.amount_in),
    amountOut: big(n.amount_out),
    leadAmount: big(n.lead?.amount),
    equivIn: big(n.amount_in),
    equivOut: big(n.amount_out),
  });
  return {
    chain: "bitcoin",
    direction: r.direction,
    seed: r.seed,
    seedAsset: BTC,
    seedAmount: big(r.seed_amount),
    minAmount: big(r.min_amount),
    allocation: r.allocation,
    rule: "pro_rata",
    leads,
    flows: r.flows.map((f) => ({
      txid: f.txid,
      hop: f.hop,
      time: f.time,
      from: f.from?.value ?? null,
      to: f.to?.value ?? null,
      from_coin: f.from_coin,
      to_coin: f.to_coin,
      asset: BTC,
      amount: big(f.amount),
      equiv: big(f.amount),
      transfer: null,
      role: f.role,
      peel: f.peel,
      note: f.note,
      mixed_in: f.mixed_in ?? null,
    })),
    labelsSeen: r.labels_seen.map((l) => ({ address: l.address.value, entity: l.entity, category: l.category, claim: l.claim })),
    smallBranches: (r.small_branches ?? []).map((b) => ({
      txid: b.txid,
      vout: b.vout,
      address: b.address?.value ?? null,
      asset: BTC,
      amount: big(b.amount),
      hop: b.hop,
      mixed_in: b.mixed_in,
    })),
    fees: big(r.stats.fees),
    belowThreshold: big(r.stats.below_threshold),
    overAllocated: 0n,
    config: {
      maxHops: r.config.max_hops,
      checkAddresses: r.config.check_addresses,
      seedShare: r.config.seed_share !== null && r.config.seed_share !== undefined ? big(r.config.seed_share) : null,
      mixedIn: r.config.mixed_in ?? null,
      continuedFrom: r.config.continued_from ?? null,
    },
    graph: {
      nodes: view.graph.nodes.map(node),
      edges: view.graph.edges.map((e) => ({
        id: e.id,
        source: e.source,
        target: e.target,
        txid: e.txid,
        hop: e.hop,
        time: e.time,
        asset: BTC,
        amount: big(e.amount),
        equiv: big(e.amount),
        role: e.role,
        peel: e.peel,
        note: e.note,
        mixed_in: null,
      })),
    },
    generatedAt: view.generated_at,
    source: { kind: "bitcoin", view },
  };
}

// ---- Ethereum and Tron ---------------------------------------------------------------------

export function asset(a: Asset): MAsset {
  return { symbol: a.symbol, decimals: a.decimals, contract: a.contract?.value ?? null };
}

/** Same asset (native coins have no contract). */
export function assetKey(a: { contract: string | null }): string {
  return a.contract ?? "";
}

const addr = (a: Address | null | undefined): string | null => a?.value ?? null;

/** The prefix of the note the engine writes on the payment into a swap. */
const SWAP_NOTE = "swapped via ";

/** A swap found in the report's graph: the edges of what was given and what was received. */
interface SwapParts {
  id: string;
  txid: string;
  address: string;
  via: string;
  gave: AccountGraphEdge[];
  got: AccountGraphEdge[];
}

function findSwaps(view: AccountTraceView): SwapParts[] {
  const edges = view.graph.edges;
  const forward = view.report.direction === "forward";
  const out: SwapParts[] = [];
  const add = (txid: string, address: string, via: string, gave: AccountGraphEdge[], got: AccountGraphEdge[]) => {
    if (gave.length === 0 || got.length === 0) return;
    const id = `swap:${txid}:${address}`;
    const s = out.find((x) => x.id === id);
    if (s) {
      for (const e of gave) if (!s.gave.includes(e)) s.gave.push(e);
      for (const e of got) if (!s.got.includes(e)) s.got.push(e);
    } else out.push({ id, txid, address, via, gave: [...gave], got: [...got] });
  };
  if (forward) {
    // Traced funds paid to a contract that swapped (`swap` on the edge; reports saved before
    // it existed say so in the note), and that transaction paid the address another asset.
    for (const e of edges) {
      const legacy = !e.swap && e.note?.startsWith(SWAP_NOTE);
      if (e.role.role !== "payment" || !(e.swap || legacy)) continue;
      const got = edges.filter((x) => x.role.role === "swap" && x.tx_hash === e.tx_hash && x.target === e.source);
      const via = e.swap
        ? (e.swap.name ?? `contract ${shortId(e.swap.contract.value, 8, 6)}`)
        : (e.note ?? "").slice(SWAP_NOTE.length);
      add(e.tx_hash, e.source, via, [e], got);
    }
  } else {
    // Backward: what the address gave (role swap), and the funds it got in the same
    // transaction in another asset (role source).
    for (const e of edges) {
      if (e.role.role !== "swap") continue;
      const got = edges.filter(
        (x) =>
          x.role.role === "source" &&
          x.tx_hash === e.tx_hash &&
          x.target === e.source &&
          assetKey(asset(x.asset)) !== assetKey(asset(e.asset)),
      );
      // Named from the contract that paid out (a labelled pool), else the one paid.
      const named = (id: string | undefined) => (id ? view.graph.nodes.find((n) => n.id === id)?.entity : undefined);
      const via =
        e.swap?.name ?? named(got[0]?.source) ?? named(e.target) ?? `contract ${shortId(e.target, 8, 6)}`;
      add(e.tx_hash, e.source, via, [e], got);
    }
  }
  return out;
}

const nativeOf = (chain: AccountChain): MAsset => ({ ...NATIVE[chain], contract: null });

export function fromAccount(view: AccountTraceView): Trace {
  const r = view.report;
  const chain = r.chain;
  const forward = r.direction === "forward";
  const seedAsset = asset(r.seed_asset);
  // The report names the seed transfer (older saved reports only in the seed text).
  const seedParts = /^(\S+) → (\S+)/.exec(r.seed);
  const seedHash = r.seed_tx ?? seedParts?.[1] ?? "";
  const recipient = r.seed_to?.value ?? seedParts?.[2] ?? "";

  // Poison: every amount is an upper bound (ADR-0012), whatever the report says about the
  // funds being mixed. An amount the report calls an on-chain fact is shown as what it is.
  const poison = r.config.rule === "poison";
  const claimOf = (c: Claim, sure = false): Claim =>
    poison && c.kind === "fact" && !sure
      ? {
          kind: "inference",
          heuristic: "allocation.poison",
          confidence: "medium",
          evidence: [
            "Poison rule: every payment made while traced funds were held counts as fully traced, so this amount is an upper bound, not an on-chain fact",
          ],
        }
      : c;
  const certainOf = (v: string | undefined): bigint | null => (v === undefined ? null : big(v));
  const leads: MLead[] = r.leads.map((l) => {
    const certain = certainOf(l.certain);
    const claim = claimOf(l.claim, certain !== null && certain > 0n && certain >= big(l.amount));
    return {
      kind: l.kind,
      title: l.title,
      category: l.category,
      address: addr(l.address),
      via: addr(l.via),
      txid: l.tx_hash,
      mixed_in: l.mixed_in ?? null,
      asset: asset(l.asset),
      amount: big(l.amount),
      equiv: big(l.seed_equivalent),
      certain,
      first_time: l.first_time,
      hops: l.hops,
      confidence: claim === l.claim ? l.confidence : "medium",
      claim,
      path: l.path,
    };
  });

  // Swaps, and the edges they replace.
  const swaps = findSwaps(view);
  const swapOf = new Map<string, { swap: SwapParts; side: "gave" | "got" }>();
  for (const s of swaps) {
    s.gave.forEach((e) => swapOf.set(e.id, { swap: s, side: "gave" }));
    s.got.forEach((e) => swapOf.set(e.id, { swap: s, side: "got" }));
  }

  // The assets each address holds traced funds in: one node per address and asset.
  const assetsAt = new Map<string, Map<string, MAsset>>();
  const holds = (address: string, a: MAsset) => {
    const m = assetsAt.get(address) ?? assetsAt.set(address, new Map()).get(address)!;
    m.set(assetKey(a), a);
  };
  for (const e of view.graph.edges) {
    const s = swapOf.get(e.id);
    const a = asset(e.asset);
    if (s) holds(s.swap.address, a);
    else {
      holds(e.source, a);
      holds(e.target, a);
    }
  }
  for (const l of leads) if (l.address) holds(l.address, l.asset);
  // Backward: who sent the traced payment (the report says; older saved reports: the
  // sources' first hop, or a lead right there).
  const senders = new Set<string>();
  if (!forward && r.seed_from) senders.add(r.seed_from.value);
  else if (!forward) {
    for (const f of r.flows) if (f.hop === 1 && f.role.role === "source") senders.add(f.to.value);
    for (const l of leads) if (l.hops === 0 && l.address && assetKey(l.asset) === assetKey(seedAsset)) senders.add(l.address);
  }
  if (!forward) {
    senders.delete(recipient);
    senders.forEach((s) => holds(s, seedAsset));
  }
  if (recipient) holds(recipient, seedAsset);
  const nodeId = (address: string, a: { contract: string | null }) => {
    const m = assetsAt.get(address);
    if (!m || m.size <= 1) return address;
    return `${address}#${a.contract ?? nativeOf(chain).symbol}`;
  };

  // Nodes.
  const rustNode = new Map(view.graph.nodes.map((n) => [n.id, n]));
  const nodes = new Map<string, MNode>();
  const blank = (id: string, address: string, a: MAsset): MNode => {
    const found = rustNode.get(address);
    // The report's graph names a node after a "Credited without a transfer" lead; the
    // address keeps its own name here (see below).
    const rn = found?.entity?.startsWith("Credited without") ? { ...found, label: shortId(address, 8, 6), entity: null, category: null, confidence: null } : found;
    return {
      id,
      chain,
      kind: "address",
      address,
      txid: null,
      label: rn?.label ?? shortId(address, 8, 6),
      seed: false,
      hop: rn?.hop ?? 0,
      entity: rn?.entity ?? null,
      category: rn?.category ?? null,
      confidence: rn?.confidence ?? null,
      lead: null,
      asset: a,
      amountIn: 0n,
      amountOut: 0n,
      leadAmount: 0n,
      equivIn: 0n,
      equivOut: 0n,
    };
  };
  const nodeFor = (address: string, a: MAsset): MNode => {
    const id = nodeId(address, a);
    return nodes.get(id) ?? nodes.set(id, blank(id, address, a)).get(id)!;
  };
  for (const s of swaps) {
    const gave = s.gave.map((e) => ({ asset: asset(e.asset), amount: big(e.amount) }));
    const got = s.got.map((e) => ({ asset: asset(e.asset), amount: big(e.amount) }));
    const contracts = [...new Set([...s.gave.map((e) => e.target), ...s.got.map((e) => e.source)])];
    nodes.set(s.id, {
      id: s.id,
      chain,
      kind: "swap",
      address: null,
      txid: s.txid,
      label: `Swap via ${s.via}`,
      seed: false,
      hop: Math.min(...s.gave.map((e) => e.hop), ...s.got.map((e) => e.hop)),
      entity: null,
      category: null,
      confidence: null,
      lead: null,
      asset: null,
      amountIn: 0n,
      amountOut: 0n,
      leadAmount: 0n,
      equivIn: 0n,
      equivOut: 0n,
      swap: { txid: s.txid, via: s.via, contracts, gave, got },
    });
  }

  // Edges (swap edges re-attached to their swap node).
  const edges: MEdge[] = [];
  for (const e of view.graph.edges) {
    const a = asset(e.asset);
    const s = swapOf.get(e.id);
    let source: MNode;
    let target: MNode;
    if (s && s.side === "gave") {
      source = nodeFor(s.swap.address, a);
      target = nodes.get(s.swap.id)!;
    } else if (s) {
      source = nodes.get(s.swap.id)!;
      target = nodeFor(s.swap.address, a);
    } else {
      source = nodeFor(e.source, a);
      target = nodeFor(e.target, a);
    }
    const amount = big(e.amount);
    const equiv = big(e.seed_equivalent);
    edges.push({
      id: e.id,
      source: source.id,
      target: target.id,
      from: e.source,
      to: e.target,
      txid: e.tx_hash,
      hop: e.hop,
      time: e.time,
      asset: a,
      amount,
      equiv,
      certain: certainOf(e.certain),
      role: s ? { role: "swap" } : e.role,
      peel: false,
      note: e.note,
      mixed_in: e.mixed_in,
    });
  }
  // Backward: the traced payment itself, from its sender to the recipient (the start).
  let seedTime: number | null = r.seed_time ?? null;
  if (seedTime === null)
    for (const l of leads) if (l.path[0] === seedHash && l.first_time !== null && l.hops === 0) seedTime = l.first_time;
  if (!forward && recipient) {
    const list = [...senders];
    for (const sender of list) {
      const into = r.flows.filter((f) => f.hop === 1 && f.role.role === "source" && f.to.value === sender);
      const here = leads.filter((l) => l.hops === 0 && l.address === sender);
      const share =
        list.length === 1
          ? big(r.seed_amount)
          : into.reduce((s, f) => s + big(f.seed_equivalent), 0n) + here.reduce((s, l) => s + l.equiv, 0n);
      const from = nodeFor(sender, seedAsset);
      const to = nodeFor(recipient, seedAsset);
      edges.push({
        id: `seed|${seedHash}|${sender}|${recipient}`,
        source: from.id,
        target: to.id,
        from: sender,
        to: recipient,
        txid: seedHash,
        hop: 0,
        time: seedTime,
        asset: seedAsset,
        amount: share,
        equiv: share,
        role: { role: "seed" },
        peel: false,
        note: "The payment traced back",
        mixed_in: null,
      });
    }
  }
  for (const e of edges) {
    const s = nodes.get(e.source)!;
    const t = nodes.get(e.target)!;
    s.amountOut += e.amount;
    s.equivOut += e.equiv;
    t.amountIn += e.amount;
    t.equivIn += e.equiv;
    s.hop = Math.min(s.hop, forward ? e.hop - 1 : e.hop);
    t.hop = Math.min(t.hop, forward ? e.hop : e.hop - 1);
  }
  // A swap node's amounts are in two assets: only the equivalents add up.
  for (const s of swaps) {
    const n = nodes.get(s.id)!;
    n.amountIn = 0n;
    n.amountOut = 0n;
  }

  // Leads on their nodes (an endpoint first, else the largest).
  const named = (l: MLead) =>
    l.kind.kind === "endpoint" || l.kind.kind === "mined" || l.kind.kind === "burned";
  // An address "credited without a transfer" keeps its own name: the funds also passed
  // through it, and the credit is one of its leads.
  const credited = (l: MLead) => l.kind.kind === "mined" && !/^Newly issued/.test(l.title);
  leads.forEach((l, i) => {
    if (!l.address) return;
    const n = nodeFor(l.address, l.asset);
    n.leadAmount += l.amount;
    n.hop = Math.min(n.hop, l.hops);
    if (named(l) && !credited(l)) {
      n.entity = l.title;
      n.category = l.category;
      n.confidence = l.confidence;
      n.label = (l.title.split(":")[0] ?? l.title).trim();
    }
    if (!n.lead) {
      n.lead = { index: i, kind: l.kind, title: l.title, confidence: l.confidence, equiv: l.equiv, others: [] };
      return;
    }
    const prev = leads[n.lead.index]!;
    if ((named(l) && !named(prev)) || (named(l) === named(prev) && l.equiv > prev.equiv)) {
      n.lead = {
        index: i,
        kind: l.kind,
        title: l.title,
        confidence: l.confidence,
        equiv: n.lead.equiv + l.equiv,
        others: [...n.lead.others, n.lead.index].sort((a, b) => a - b),
      };
    } else {
      n.lead.others = [...n.lead.others, i].sort((a, b) => a - b);
      n.lead.equiv += l.equiv;
    }
    if (l.kind.kind === "at_rest" && n.confidence === null && l.claim.kind === "fact") n.confidence = "certain";
  });

  // The start: the recipient (forward: it holds the traced funds; backward: the payment's end).
  if (recipient) nodeFor(recipient, seedAsset).seed = true;

  // Contracts only passed through in a swap are not drawn on their own.
  const used = new Set(edges.flatMap((e) => [e.source, e.target]));
  const kept = [...nodes.values()].filter((n) => used.has(n.id) || n.lead || n.seed);

  return {
    chain,
    direction: r.direction,
    seed: r.seed,
    seedAsset,
    seedAmount: big(r.seed_amount),
    minAmount: big(r.min_amount),
    allocation: r.allocation,
    rule: r.config.rule,
    leads,
    flows: r.flows.map((f) => ({
      txid: f.tx_hash,
      hop: f.hop,
      time: f.time,
      from: f.from.value,
      to: f.to.value,
      asset: asset(f.asset),
      amount: big(f.amount),
      equiv: big(f.seed_equivalent),
      transfer: big(f.transfer_amount),
      certain: certainOf(f.certain),
      role: f.role,
      peel: false,
      note: f.note,
      mixed_in: f.mixed_in ?? null,
    })),
    labelsSeen: r.labels_seen.map((l) => ({ address: l.address.value, entity: l.entity, category: l.category, claim: l.claim })),
    smallBranches: (r.small_branches ?? []).map((b) => ({
      txid: b.tx_hash,
      vout: null,
      address: b.to.value,
      asset: asset(b.asset),
      amount: big(b.amount),
      hop: b.hop,
      mixed_in: null,
    })),
    fees: big(r.stats.fees),
    belowThreshold: big(r.stats.below_threshold),
    overAllocated: big(r.stats.over_allocated),
    config: {
      maxHops: r.config.max_hops,
      checkAddresses: r.config.check_addresses,
      seedShare: r.config.seed_share ? big(r.config.seed_share) : null,
      mixedIn: r.config.mixed_in,
      continuedFrom: r.config.continued_from,
    },
    graph: { nodes: kept, edges },
    generatedAt: view.generated_at,
    source: { kind: "account", view },
  };
}

// ---- either ----------------------------------------------------------------------------------

const cache = new WeakMap<object, Trace>();

function isTrace(v: Trace | TraceView | AccountTraceView): v is Trace {
  return "source" in v && "graph" in v && "seedAmount" in v;
}

/** The model of any trace view (cached per view object; a `Trace` is returned as it is). */
export function toTrace(v: Trace | TraceView | AccountTraceView): Trace {
  if (isTrace(v)) return v;
  let t = cache.get(v);
  if (!t) {
    t = "chain" in v.report ? fromAccount(v as AccountTraceView) : fromBtc(v as TraceView);
    cache.set(v, t);
  }
  return t;
}

// ---- helpers -----------------------------------------------------------------------------------

/** Rule names in plain words. */
export const RULE_NAMES: Record<AllocationRule, string> = {
  pro_rata: "Pro-rata",
  fifo: "FIFO",
  lifo: "LIFO",
  libr: "LIBR",
  poison: "Poison",
};

/** What each rule means (TRACING.md §5), for the trace form and the exports. */
export const RULE_HELP: Record<AllocationRule, string> = {
  pro_rata:
    "Each payment from an address that also holds other money carries the traced share of its balance at that moment. No single payment is overstated. The default.",
  fifo: "First in, first out: payments are taken from the oldest funds first, so traced funds leave in the order they arrived.",
  lifo: "Last in, first out: payments are taken from the newest funds first.",
  libr:
    "Lowest intermediate balance: traced funds stay in the address as long as its balance allows; a payment carries traced funds only when it takes the balance below the traced amount still held.",
  poison:
    "Upper bound: every payment made while traced funds were held counts as fully traced. Amounts can add up to more than the traced amount. Use it to find every possible destination, not to state amounts.",
};

/** The short tag on an amount that is an allocation, not an on-chain fact. */
export function allocationTag(t: Trace): string {
  if (t.chain === "bitcoin" || t.rule === "pro_rata") return "pro-rata share";
  if (t.rule === "poison") return "upper bound (Poison)";
  return `${RULE_NAMES[t.rule]} allocation`;
}

/** Whether a lead's amount is an allocation under the rule rather than an on-chain fact. An
 * account amount that is all traced funds whatever the rule (`certain`, e.g. mixed only with
 * dust) is a fact. */
export function isAllocated(
  t: Trace,
  l: { mixed_in: string | null; asset: MAsset; amount?: bigint; certain?: bigint | null },
): boolean {
  if (t.chain !== "bitcoin" && isCertain(l)) return false;
  if (t.rule === "poison" && t.chain !== "bitcoin") return true;
  return l.mixed_in !== null || assetKey(l.asset) !== assetKey(t.seedAsset);
}

/** Whether all of an amount is traced funds whatever the rule. */
export function isCertain(l: { amount?: bigint; certain?: bigint | null }): boolean {
  return l.amount !== undefined && l.amount > 0n && l.certain != null && l.certain >= l.amount;
}

/** The part of an allocated amount that is traced funds whatever the rule, when there is one
 * (null: none, or all of it). */
export function certainPart(l: { amount: bigint; certain?: bigint | null }): bigint | null {
  return l.certain != null && l.certain > 0n && l.certain < l.amount ? l.certain : null;
}

/** The amount text of a node, compact (graph labels): its own asset, or "X → Y" for a swap. */
export function nodeAmountText(n: MNode, amount: bigint): string {
  if (n.swap) {
    const side = (xs: { asset: MAsset; amount: bigint }[]) =>
      groupByAsset(xs)
        .map((x) => `${formatUnitsShort(x.amount, x.asset.decimals)} ${x.asset.symbol}`)
        .join(" + ");
    return `${side(n.swap.gave)} → ${side(n.swap.got)}`;
  }
  const a = n.asset ?? BTC;
  return `${formatUnitsShort(amount, a.decimals)} ${a.symbol}`;
}

/** Totals per asset, in first-seen order. */
export function groupByAsset(xs: { asset: MAsset; amount: bigint }[]): { asset: MAsset; amount: bigint }[] {
  const out: { asset: MAsset; amount: bigint }[] = [];
  for (const x of xs) {
    const row = out.find((r) => assetKey(r.asset) === assetKey(x.asset));
    if (row) row.amount += x.amount;
    else out.push({ asset: x.asset, amount: x.amount });
  }
  return out;
}

/** Assets the trace knows by symbol (to restart from a seed written with its symbol). */
export function traceTokens(t: Trace): { symbol: string; contract: string | null }[] {
  return groupByAsset([
    { asset: t.seedAsset, amount: 0n },
    ...t.flows.map((f) => ({ asset: f.asset, amount: 0n })),
    ...t.leads.map((l) => ({ asset: l.asset, amount: 0n })),
  ]).map((x) => ({ symbol: x.asset.symbol, contract: x.asset.contract }));
}

/** When the seed transaction (or a transaction on a route) happened, if the report says. */
export function seedOutputTime(t: Trace, txid: string): { time: number | null } | null {
  if (t.source.kind === "bitcoin") {
    const o = t.source.view.report.seed_outputs.find((x) => x.txid === txid);
    return o ? { time: o.time ?? null } : null;
  }
  const e = t.graph.edges.find((x) => x.txid === txid && x.role.role === "seed");
  if (e) return { time: e.time };
  const l = t.leads.find((x) => x.hops === 0 && x.path[0] === txid);
  return l ? { time: l.first_time } : null;
}

/** Link to a transaction of this trace's chain. */
export function txHref(t: Trace, txid: string): string {
  return t.chain === "bitcoin" ? href({ page: "tx", txid }) : href({ page: "atx", chain: t.chain, hash: txid });
}

/** Link to an address of this trace's chain. */
export function addressHref(t: Trace, address: string): string {
  return t.chain === "bitcoin" ? href({ page: "address", address }) : href({ page: "aaddress", chain: t.chain, address });
}
