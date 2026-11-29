// Trace graph → what is drawn. Pure functions, unit-tested.
//
// Two layers:
// 1. The trace report's graph: every address and transfer the trace touched (complete).
// 2. The *display* graph built here, which keeps large traces readable:
//    - flows below a share of the traced amount are hidden (with a notice);
//    - many small leaf branches of one parent are grouped into one node;
//    - runs of plain pass-through addresses are collapsed into one node.
//    Groups and chains expand on click. The main route to every lead the user selects is
//    revealed and stays drawn, so the graph does not jump around: its addresses are never
//    hidden or grouped (plain pass-through runs on it stay collapsed, highlighted). The
//    leads panel always lists every lead.
//
// Meaning is encoded by shape AND colour AND border (never colour alone):
// what a node is (category), what happened there (lead kind), and how sure we are
// (dashed border = inferred, solid = fact or label).

import type { ElementDefinition, StylesheetJsonBlock } from "cytoscape";
import type { AccountTraceView, TraceView } from "../api/types";
import { formatUnitsShort, shareBasisPoints, shortId } from "./format";
import { NODE_STYLES, type NodeStyleKey, nodeStyleKey } from "./meaning";
import { type MAsset, type MEdge, type MNode, type Trace, assetKey, groupByAsset, nodeAmountText, toTrace } from "./model";

/** Any trace: the model, or a Bitcoin or account view (converted once, cached). */
export type AnyTrace = Trace | TraceView | AccountTraceView;

export interface Palette {
  ink: string;
  muted: string;
  surface: string;
  trail: string;
  amber: string;
  nodes: Record<NodeStyleKey, string>;
}

export const NODE_SHAPES: Record<NodeStyleKey, string> = {
  seed: "diamond",
  sanctioned: "octagon",
  crime: "triangle",
  mixer: "hexagon",
  exchange: "round-rectangle",
  mining: "barrel",
  defi: "round-pentagon",
  service: "round-rectangle",
  unidentified: "round-rectangle",
  at_rest: "ellipse",
  unexplored: "ellipse",
  transaction: "round-tag",
  swap: "concave-hexagon",
  origin: "barrel",
  address: "ellipse",
};

/** Graphs with more original nodes than this start with small flows hidden. */
export const LARGE_GRAPH_NODES = 40;
/** Default "hide flows under" steps for large graphs (basis points of the traced amount):
 * the smallest one that brings the drawn graph down to READABLE_NODES is used. */
export const DEFAULT_MIN_BP_STEPS = [100, 200, 300, 500, 750, 1000];
/** About as many nodes as fit on one screen at a readable zoom. */
export const READABLE_NODES = 40;
/** Leaf siblings of one kind under one parent before they are grouped. */
const GROUP_OVER = 4;
/** Largest leaves kept visible when a group is formed. */
const GROUP_KEEP = 2;
/** Shortest run of pass-through addresses that is collapsed. */
const CHAIN_MIN = 3;
/** Edges below this share get no permanent label in busy graphs (shown on hover). */
const LABEL_MIN_BP = 100;
const BUSY_EDGES = 20;
/** Edges meeting at one node before their labels move to the unshared end. */
const FAN = 3;
/** Fan combs: shortest and longest stub before the trunk (px), and the room around amounts. */
const MIN_TURN = 112;
const MAX_TURN = 200;
const STUB_GAP = 8;
const ARROW_ROOM = 8;

/** Width of an edge amount label (12px monospace, with its background padding). */
export function labelWidth(label: string): number {
  return label.length * 7.4 + 6;
}

const max = (...xs: bigint[]): bigint => xs.reduce((a, b) => (b > a ? b : a));
/** Larger first (for sorts). */
const desc = (a: bigint, b: bigint): number => (b > a ? 1 : b < a ? -1 : 0);

function basis(t: Trace, n: MNode): "fact" | "inference" | "attribution" | "none" {
  if (!n.lead) return n.entity ? "attribution" : "none";
  const lead = t.leads[n.lead.index];
  return lead ? lead.claim.kind : "none";
}

/** Long names (third-party labels can be hundreds of characters) are shortened on the
 * graph; the details panel shows them in full. */
function clip(label: string, max = 48): string {
  return label.length > max ? `${label.slice(0, max - 1).trimEnd()}…` : label;
}

/** Share of the traced amount as a fraction, for sizes only (from integers; never shown). */
function sizeShare(part: bigint, total: bigint): number {
  if (total <= 0n) return 0;
  const p = part > total ? total : part < 0n ? 0n : part;
  return Number((p * 1_000_000_000_000n) / total) / 1e12;
}

export function nodeSize(equiv: bigint, seedAmount: bigint): number {
  return Math.round(24 + 34 * Math.sqrt(sizeShare(equiv, seedAmount)));
}

export function edgeWidth(equiv: bigint, seedAmount: bigint): number {
  return Math.round((1.25 + 9 * Math.sqrt(sizeShare(equiv, seedAmount))) * 10) / 10;
}

/** The traced amount at a node, as a seed equivalent: what passed through it, or what ended
 * there if more. A node where part of the funds stopped but more moved on shows the larger. */
export function nodeEquiv(n: MNode): bigint {
  return max(n.lead?.equiv ?? 0n, n.equivIn, n.equivOut);
}

/** The same in the node's own asset (for its label). */
export function nodeAmount(n: MNode): bigint {
  return max(n.leadAmount, n.amountIn, n.amountOut);
}

/** "1.20 ETH", or "1.20 ETH + 300.00 USDT" for transfers in several assets. Bitcoin lines
 * carry the number only (one asset; the legend and the PNG say BTC). */
function amountsLabel(xs: { asset: MAsset; amount: bigint }[], unit = true): string {
  return groupByAsset(xs)
    .map((x) => `${formatUnitsShort(x.amount, x.asset.decimals)}${unit ? ` ${x.asset.symbol}` : ""}`)
    .join(" + ");
}

/** Every route by which the traced funds reached a lead from the start: the lead and all
 * its ancestors (forward: what sent funds to it, transitively; backward: what it funded on
 * the way to the start). Siblings of the same transactions are not on it. */
export function leadPath(view: AnyTrace, leadIndex: number): { nodes: Set<string>; edges: Set<string> } {
  const t = toTrace(view);
  const nodes = new Set<string>();
  const edges = new Set<string>();
  const start = nodeForLead(t, leadIndex);
  if (!t.leads[leadIndex] || !start) return { nodes, edges };
  const forward = t.direction === "forward";
  // Edges by the node they lead back from.
  const back = new Map<string, MEdge[]>();
  for (const e of t.graph.edges) {
    if (e.source === e.target) continue;
    const from = forward ? e.target : e.source;
    (back.get(from) ?? back.set(from, []).get(from)!).push(e);
  }
  const queue = [start.id];
  nodes.add(start.id);
  while (queue.length) {
    const id = queue.pop()!;
    for (const e of back.get(id) ?? []) {
      edges.add(e.id);
      const next = forward ? e.source : e.target;
      if (!nodes.has(next)) {
        nodes.add(next);
        queue.push(next);
      }
    }
  }
  return { nodes, edges };
}

/** The main route from a lead back to the start: at each step the largest transfer on the
 * lead's path. This is what must be drawn to show the lead; other routes are drawn if large
 * enough (tiny side transfers of the same transactions would only add clutter). */
export function leadSpine(view: AnyTrace, leadIndex: number): { nodes: Set<string>; edges: Set<string> } {
  const t = toTrace(view);
  const path = leadPath(t, leadIndex);
  const nodes = new Set<string>();
  const edges = new Set<string>();
  const start = nodeForLead(t, leadIndex);
  if (!start) return { nodes, edges };
  const forward = t.direction === "forward";
  let cur = start.id;
  nodes.add(cur);
  for (;;) {
    const back = t.graph.edges.filter(
      (e) => path.edges.has(e.id) && e.source !== e.target && (forward ? e.target === cur : e.source === cur),
    );
    if (back.length === 0) break;
    const e = back.reduce((a, b) => (b.equiv > a.equiv ? b : a));
    const next = forward ? e.source : e.target;
    edges.add(e.id);
    if (nodes.has(next)) break;
    nodes.add(next);
    cur = next;
  }
  return { nodes, edges };
}

/** The graph node where a lead ends (several leads can end at one address). */
export function nodeForLead(view: AnyTrace, leadIndex: number): MNode | undefined {
  return toTrace(view).graph.nodes.find((n) => n.lead && (n.lead.index === leadIndex || n.lead.others.includes(leadIndex)));
}

export function edgeById(view: AnyTrace, id: string): MEdge | undefined {
  return toTrace(view).graph.edges.find((e) => e.id === id);
}

export function nodeById(view: AnyTrace, id: string): MNode | undefined {
  return toTrace(view).graph.nodes.find((n) => n.id === id);
}

// ---- display graph ----------------------------------------------------------------------

export interface DisplayOptions {
  /** Hide flows below this share of the traced amount (basis points). */
  minShareBp: number;
  /** Group small leaf branches and collapse plain chains. */
  simplify: boolean;
  /** Group and chain ids the user expanded. */
  expanded: ReadonlySet<string>;
  /** Report node ids that must stay visible and ungrouped (revealed lead routes). */
  keep: ReadonlySet<string>;
  /** Report edge ids drawn whatever their size (revealed lead routes). */
  keepEdges: ReadonlySet<string>;
}

export interface DisplayGroup {
  id: string;
  kind: "group" | "chain";
  /** Report node ids it stands for, largest first. */
  members: string[];
  /** Traced value entering the group, as a seed equivalent (shares and sizes). */
  equiv: bigint;
  /** Chains: traced value leaving the last address (the rest left in hidden branches or
   * went to fees), as a seed equivalent. Groups: same as `equiv`. */
  equivOut: bigint;
  /** The same in the transfers' own assets. */
  amounts: { asset: MAsset; amount: bigint }[];
  amountsOut: { asset: MAsset; amount: bigint }[];
  styleKey: NodeStyleKey;
}

export interface Display {
  elements: ElementDefinition[];
  /** Report node id → displayed node id (itself, a group or a chain). */
  nodeOf: Map<string, string>;
  /** Report edge id → displayed edge id (edges inside a collapsed run map to its line). */
  edgeOf: Map<string, string>;
  /** Displayed edge id → the report edges it actually draws (its own transfers only). */
  edgeMembers: Map<string, string[]>;
  groups: Map<string, DisplayGroup>;
  /** Report nodes not drawn because their flows are below the threshold. */
  hidden: number;
  /** Report nodes not linked to the start by any flow (cannot be drawn at any setting). */
  unlinked: number;
  /** Report nodes drawn individually. */
  shown: number;
  total: number;
}

const isGroupId = (id: string) => id.startsWith("group:") || id.startsWith("chain:");
export { isGroupId };

export function buildDisplay(view: AnyTrace, o: DisplayOptions): Display {
  const t = toTrace(view);
  const fwd = t.direction === "forward";
  const seedAmount = t.seedAmount;
  const byId = new Map(t.graph.nodes.map((n) => [n.id, n]));
  const away = (e: MEdge) => (fwd ? e.target : e.source);
  const toward = (e: MEdge) => (fwd ? e.source : e.target);
  const share = (equiv: bigint) => Number(shareBasisPoints(equiv, seedAmount));

  // 1. Hide small flows, then keep what is still connected to the seed.
  const kept = t.graph.edges.filter((e) => share(e.equiv) >= o.minShareBp || o.keepEdges.has(e.id));
  const visible = new Set<string>();
  // Start points too: a trace of every output of a large batch has many small ones. Keep
  // those with a large enough flow or amount, and always at least the largest.
  const touched = new Set(kept.flatMap((e) => [e.source, e.target]));
  const seeds = t.graph.nodes.filter((n) => n.seed).sort((a, b) => desc(nodeEquiv(a), nodeEquiv(b)));
  const queue = seeds
    .filter((n, i) => i === 0 || touched.has(n.id) || share(nodeEquiv(n)) >= o.minShareBp || o.keep.has(n.id))
    .map((n) => n.id);
  queue.forEach((id) => visible.add(id));
  o.keep.forEach((id) => visible.add(id));
  queue.push(...o.keep);
  while (queue.length) {
    const id = queue.shift()!;
    for (const e of kept) {
      if (e.source === e.target || toward(e) !== id) continue;
      const next = away(e);
      if (!visible.has(next)) {
        visible.add(next);
        queue.push(next);
      }
    }
  }
  const edges = kept.filter((e) => visible.has(e.source) && visible.has(e.target));
  // Nodes no flow links to the start, whatever the threshold (should not happen; counted
  // apart so the notice never blames the slider for them).
  const linked = new Set(t.graph.nodes.filter((n) => n.seed).map((n) => n.id));
  for (let grew = true; grew; ) {
    grew = false;
    for (const e of t.graph.edges) {
      if (linked.has(toward(e)) && !linked.has(away(e))) {
        linked.add(away(e));
        grew = true;
      }
    }
  }

  // Children (away from the seed) and parents, ignoring self-transfers.
  const children = new Map<string, MEdge[]>();
  const parents = new Map<string, MEdge[]>();
  for (const e of edges) {
    if (e.source === e.target) continue;
    (children.get(toward(e)) ?? children.set(toward(e), []).get(toward(e))!).push(e);
    (parents.get(away(e)) ?? parents.set(away(e), []).get(away(e))!).push(e);
  }

  const nodeOf = new Map<string, string>();
  const groups = new Map<string, DisplayGroup>();

  if (o.simplify) {
    // 2. Group leaf branches: same parent, same kind, many of them.
    for (const [parent, out] of children) {
      const leaves = new Map<NodeStyleKey, MEdge[]>();
      for (const e of out) {
        const c = away(e);
        const n = byId.get(c);
        if (!n || n.seed || o.keep.has(c) || children.has(c) || (parents.get(c)?.length ?? 0) !== 1) continue;
        const key = nodeStyleKey(n);
        (leaves.get(key) ?? leaves.set(key, []).get(key)!).push(e);
      }
      for (const [key, list] of leaves) {
        if (list.length <= GROUP_OVER) continue;
        const id = `group:${parent}:${key}`;
        if (o.expanded.has(id)) continue;
        list.sort((a, b) => desc(a.equiv, b.equiv));
        const members = list.slice(GROUP_KEEP);
        const equiv = members.reduce((s, e) => s + e.equiv, 0n);
        const amounts = groupByAsset(members.map((e) => ({ asset: e.asset, amount: e.amount })));
        groups.set(id, {
          id,
          kind: "group",
          members: members.map(away),
          equiv,
          equivOut: equiv,
          amounts,
          amountsOut: amounts,
          styleKey: key,
        });
        members.forEach((e) => nodeOf.set(away(e), id));
      }
    }

    // 3. Collapse runs of plain pass-through addresses.
    const plain = (id: string) => {
      const n = byId.get(id);
      return (
        !!n &&
        !n.seed &&
        !n.lead &&
        !n.entity &&
        n.kind === "address" &&
        !nodeOf.has(id) &&
        (parents.get(id)?.length ?? 0) === 1 &&
        (children.get(id)?.length ?? 0) === 1
      );
    };
    for (const id of visible) {
      if (!plain(id)) continue;
      const up = toward(parents.get(id)![0]!);
      if (plain(up)) continue; // not the start of a run
      const run = [id];
      let cur = id;
      for (;;) {
        const next = away(children.get(cur)![0]!);
        if (!plain(next)) break;
        run.push(next);
        cur = next;
      }
      if (run.length < CHAIN_MIN) continue;
      const cid = `chain:${run[0]}`;
      if (o.expanded.has(cid)) continue;
      const first = parents.get(run[0]!)![0]!;
      const last = children.get(run[run.length - 1]!)![0]!;
      groups.set(cid, {
        id: cid,
        kind: "chain",
        members: run,
        equiv: first.equiv,
        equivOut: last.equiv,
        amounts: [{ asset: first.asset, amount: first.amount }],
        amountsOut: [{ asset: last.asset, amount: last.amount }],
        styleKey: "address",
      });
      run.forEach((m) => nodeOf.set(m, cid));
    }
  }

  // 4. Emit nodes.
  const elements: ElementDefinition[] = [];
  /** Traced value moving on from each drawn node (forward: out of it; backward: into it),
   * as a seed equivalent and in its own asset. */
  const onward = new Map<string, { equiv: bigint; amount: bigint; asset: MAsset | null }>();
  let shown = 0;
  for (const id of visible) {
    if (nodeOf.has(id)) continue;
    nodeOf.set(id, id);
    const n = byId.get(id)!;
    const styleKey = nodeStyleKey(n);
    const b = basis(t, n);
    // The traced transaction (all-outputs traces) stands for the whole traced amount,
    // including outputs too small to follow.
    const whole = n.seed && n.kind === "transaction";
    const equiv = whole ? seedAmount : nodeEquiv(n);
    const amount = whole ? seedAmount : nodeAmount(n);
    if (!whole)
      onward.set(id, { equiv: fwd ? n.equivOut : n.equivIn, amount: fwd ? n.amountOut : n.amountIn, asset: n.asset });
    shown++;
    const text = nodeAmountText(n, amount);
    elements.push({
      group: "nodes",
      data: {
        id,
        // Endpoints often share a name ("Likely service"): a short id tells them apart.
        label: n.entity ? `${clip(n.label)}\n${shortId(n.address ?? n.txid ?? id, 6, 4)}\n${text}` : `${clip(n.label)}\n${text}`,
        size: nodeSize(equiv, seedAmount),
        isLead: n.lead ? 1 : 0,
      },
      classes: [styleKey, n.lead ? "lead" : "", b].filter(Boolean).join(" "),
    });
  }
  for (const g of groups.values()) {
    if (g.kind === "chain")
      onward.set(g.id, { equiv: g.equiv, amount: g.amounts[0]?.amount ?? 0n, asset: g.amounts.length === 1 ? g.amounts[0]!.asset : null });
    const label =
      g.kind === "chain"
        ? `${g.members.length} addresses in a row`
        : `${g.members.length} more: ${NODE_STYLES[g.styleKey].name.toLowerCase()}`;
    elements.push({
      group: "nodes",
      data: {
        id: g.id,
        label: `${label}\n${amountsLabel(g.amounts)}`,
        size: nodeSize(g.equiv, seedAmount),
        isLead: 0,
      },
      classes: [g.styleKey, g.kind].join(" "),
    });
  }

  // 5. Emit edges. Transfers between the same two drawn nodes (several transactions, or
  //    members of a group or chain) are drawn as one combined edge with their total.
  const edgeOf = new Map<string, string>();
  interface Merged {
    source: string;
    target: string;
    equiv: bigint;
    amounts: { asset: MAsset; amount: bigint }[];
    members: MEdge[];
  }
  const merged = new Map<string, Merged>();
  for (const e of edges) {
    const s = nodeOf.get(e.source)!;
    const tg = nodeOf.get(e.target)!;
    if (s === tg && isGroupId(s)) {
      // Inside a chain: highlight maps to the chain node's incoming edge (set below).
      continue;
    }
    const key = `${s}|${tg}`;
    const m = merged.get(key) ?? merged.set(key, { source: s, target: tg, equiv: 0n, amounts: [], members: [] }).get(key)!;
    // An address paying itself again and again moves the same coins each time: the total
    // is the largest single move, not the sum.
    if (s === tg) {
      if (e.equiv > m.equiv) {
        m.equiv = e.equiv;
        m.amounts = [{ asset: e.asset, amount: e.amount }];
      }
    } else {
      m.equiv += e.equiv;
      m.amounts = groupByAsset([...m.amounts, { asset: e.asset, amount: e.amount }]);
    }
    m.members.push(e);
  }
  const busy = merged.size > BUSY_EDGES;
  const edgeMembers = new Map<string, string[]>();
  // Where several edges meet at one node, their amounts would pile up there: put the label
  // at the other, unshared end (by each source for a fan-in, by each target for a fan-out).
  const inDeg = new Map<string, number>();
  const outDeg = new Map<string, number>();
  for (const m of merged.values()) {
    if (m.source === m.target) continue;
    inDeg.set(m.target, (inDeg.get(m.target) ?? 0) + 1);
    outDeg.set(m.source, (outDeg.get(m.source) ?? 0) + 1);
  }
  // A line's amount is in the asset of the point it leaves (shown on that point), so it
  // carries no unit, as for Bitcoin; lines out of a swap, or with several assets, say theirs.
  const unitNeeded = (m: Merged) => {
    if (m.amounts.length !== 1) return true;
    const from = byId.get(m.members[0]!.source);
    return !from?.asset || assetKey(from.asset) !== assetKey(m.amounts[0]!.asset);
  };
  const labelOf = (m: Merged) =>
    amountsLabel(m.amounts, unitNeeded(m)) +
    (m.members.length > 1 ? (m.source === m.target ? `, to itself ${m.members.length} times` : ` (${m.members.length} tx)`) : "");
  // A fan's stubs are as long as its widest amount needs: the amount sits between the
  // node and the trunk, never over the node or across the trunk.
  const sizeOf = new Map<string, number>();
  for (const el of elements) if (el.group === "nodes") sizeOf.set(String(el.data.id), Number(el.data.size ?? 30));
  const fanTurn = new Map<string, number>();
  for (const m of merged.values()) {
    if (m.source === m.target) continue;
    const fanIn = (inDeg.get(m.target) ?? 0) >= FAN && (outDeg.get(m.source) ?? 0) === 1;
    const fanOut = (outDeg.get(m.source) ?? 0) >= FAN && (inDeg.get(m.target) ?? 0) === 1;
    if (!fanIn && !fanOut) continue;
    const end = fanIn ? m.source : m.target;
    const need = (sizeOf.get(end) ?? 30) / 2 + STUB_GAP + labelWidth(labelOf(m)) + STUB_GAP + (fanOut ? ARROW_ROOM : 0);
    const key = fanIn ? `in:${m.target}` : `out:${m.source}`;
    fanTurn.set(key, Math.min(MAX_TURN, Math.max(fanTurn.get(key) ?? MIN_TURN, need)));
  }
  for (const [key, m] of merged) {
    const first = m.members[0]!;
    const single = m.members.length === 1 && !isGroupId(m.source) && !isGroupId(m.target);
    const id = single ? first.id : `agg|${key}`;
    m.members.forEach((e) => edgeOf.set(e.id, id));
    edgeMembers.set(
      id,
      m.members.map((e) => e.id),
    );
    const bp = share(m.equiv);
    const roles = new Set(m.members.map((e) => e.role.role));
    const peel = m.members.every((e) => e.peel);
    const loop = m.source === m.target;
    const minor = busy && bp < LABEL_MIN_BP;
    const fanIn = (inDeg.get(m.target) ?? 0) >= FAN && (outDeg.get(m.source) ?? 0) === 1;
    const fanOut = (outDeg.get(m.source) ?? 0) >= FAN && (inDeg.get(m.target) ?? 0) === 1;
    const width = loop ? Math.min(edgeWidth(m.equiv, seedAmount), 3) : edgeWidth(m.equiv, seedAmount);
    const label = labelOf(m);
    elements.push({
      group: "edges",
      data: {
        id,
        source: m.source,
        target: m.target,
        label,
        width,
        // Fans: where the comb turns, and where the amount sits on the stub.
        turn: fanIn ? fanTurn.get(`in:${m.target}`) : fanOut ? -(fanTurn.get(`out:${m.source}`) ?? MIN_TURN) : undefined,
        stubOffset:
          fanIn || fanOut
            ? Math.round(
                (sizeOf.get(fanIn ? m.source : m.target) ?? 30) / 2 +
                  STUB_GAP +
                  (fanOut ? ARROW_ROOM : 0) +
                  labelWidth(label) / 2,
              )
            : undefined,
        // Keep the amount clear of the line and its arrow, however thick the line is.
        labelDy: -Math.round(6 + 1.6 * width),
        weight: 1 + Math.round(bp / 100),
        // For ordering only (largest flows are routed first): never shown.
        amount: Number(m.equiv),
        count: m.members.length,
      },
      classes: [
        roles.size === 1 ? first.role.role : "payment",
        peel ? "peel" : "",
        loop ? "loop" : "",
        minor ? "minor" : "",
        !loop && fanIn ? "fan-in" : "",
        !loop && fanOut ? "fan-out" : "",
        !minor && !loop && fanIn ? "lbl-src" : "",
        !minor && !loop && fanOut ? "lbl-tgt" : "",
      ]
        .filter(Boolean)
        .join(" "),
    });
  }
  // Funds moving on from a node by flows not drawn (hidden by the slider): say how much on
  // the node, so value never silently disappears from the drawing.
  const drawn = new Map<string, { equiv: bigint; amount: bigint }>();
  for (const m of merged.values()) {
    if (m.source === m.target) continue;
    const at = fwd ? m.source : m.target;
    const d = drawn.get(at) ?? { equiv: 0n, amount: 0n };
    d.equiv += m.equiv;
    d.amount += m.amounts.reduce((s, x) => s + x.amount, 0n);
    drawn.set(at, d);
  }
  const notable = max(1n, seedAmount / 200n);
  for (const el of elements) {
    if (el.group !== "nodes") continue;
    const id = String(el.data.id);
    const on = onward.get(id);
    if (!on) continue;
    const d = drawn.get(id) ?? { equiv: 0n, amount: 0n };
    if (on.equiv - d.equiv < notable) continue;
    // In the node's own asset when it has one (always for Bitcoin), else as an equivalent.
    const text = on.asset
      ? `${formatUnitsShort(on.amount - d.amount, on.asset.decimals)} ${on.asset.symbol}`
      : `${formatUnitsShort(on.equiv - d.equiv, t.seedAsset.decimals)} ${t.seedAsset.symbol} equivalent`;
    el.data.label = `${el.data.label}\n+${text} hidden`;
  }

  // Edges inside a chain highlight as the chain's incoming edge.
  for (const e of edges) {
    if (edgeOf.has(e.id)) continue;
    const c = nodeOf.get(e.source)!;
    const incoming = [...merged.values()].find((m) => m.target === c || m.source === c);
    if (incoming) edgeOf.set(e.id, edgeOf.get(incoming.members[0]!.id)!);
  }

  return {
    elements,
    nodeOf,
    edgeOf,
    edgeMembers,
    groups,
    hidden: t.graph.nodes.filter((n) => !visible.has(n.id) && linked.has(n.id)).length,
    unlinked: t.graph.nodes.filter((n) => !visible.has(n.id) && !linked.has(n.id)).length,
    shown,
    total: t.graph.nodes.length,
  };
}

/** Report path → displayed ids. */
export function displayPath(d: Display, path: { nodes: Set<string>; edges: Set<string> }) {
  const nodes = new Set<string>();
  const edges = new Set<string>();
  path.nodes.forEach((id) => {
    const x = d.nodeOf.get(id);
    if (x) nodes.add(x);
  });
  path.edges.forEach((id) => {
    const x = d.edgeOf.get(id);
    if (x) edges.add(x);
  });
  return { nodes, edges };
}

/** Default display threshold for a trace: nothing hidden in small graphs; in large ones the
 * smallest step that keeps the simplified graph readable (the user can lower it). */
export function defaultMinShareBp(view: AnyTrace): number {
  const t = toTrace(view);
  if (t.graph.nodes.length <= LARGE_GRAPH_NODES) return 0;
  const drawn = (bp: number) =>
    buildDisplay(t, { minShareBp: bp, simplify: true, expanded: new Set(), keep: new Set(), keepEdges: new Set() }).elements.filter(
      (e) => e.group === "nodes",
    ).length;
  return DEFAULT_MIN_BP_STEPS.find((bp) => drawn(bp) <= READABLE_NODES) ?? DEFAULT_MIN_BP_STEPS.at(-1)!;
}

// ---- style ------------------------------------------------------------------------------

export function graphStyle(p: Palette): StylesheetJsonBlock[] {
  const nodeColor = (k: NodeStyleKey) => ({
    selector: `node.${k}`,
    style: { "background-color": p.nodes[k], shape: NODE_SHAPES[k] as never },
  });
  return [
    {
      selector: "node",
      style: {
        width: "data(size)",
        height: "data(size)",
        label: "data(label)",
        "font-family": "Atkinson Hyperlegible Next, system-ui, sans-serif",
        "font-size": 13,
        "min-zoomed-font-size": 7,
        color: p.ink,
        "text-wrap": "wrap",
        // Narrow labels: wide ones reach under neighbouring edges.
        "text-max-width": "112px",
        "text-valign": "bottom",
        "text-margin-y": 6,
        "text-background-color": p.surface,
        "text-background-opacity": 0.9,
        "text-background-padding": "2px",
        "text-background-shape": "roundrectangle",
        "border-width": 2,
        "border-color": p.surface,
        "transition-property": "opacity, border-color, border-width",
        "transition-duration": 150,
      },
    },
    ...(Object.keys(NODE_SHAPES) as NodeStyleKey[]).map(nodeColor),
    // Inferred identifications get a dashed outline; facts and labels a solid one.
    { selector: "node.lead", style: { "border-width": 3, "border-color": p.ink } },
    { selector: "node.inference", style: { "border-style": "dashed" } },
    // Named from a third-party label: an outer ring, so a name on the graph is never read as
    // an on-chain fact (the details give the source).
    {
      selector: "node.attribution",
      style: {
        "outline-width": 2,
        "outline-style": "solid",
        "outline-color": p.ink,
        "outline-offset": 3,
        "outline-opacity": 0.7,
      } as never,
    },
    {
      selector: "node.at_rest",
      style: { "border-style": "double", "border-width": 5, "border-color": p.nodes.at_rest, "background-opacity": 0.35 },
    },
    { selector: "node.unexplored", style: { "border-style": "dotted", "background-opacity": 0.35, "border-color": p.muted } },
    { selector: "node.seed", style: { "border-width": 3, "border-color": p.amber } },
    // Long names (chains, transactions) may use a wider label.
    { selector: "node.chain, node.transaction, node.group", style: { "text-max-width": "190px" } },
    // Groups look stacked (double outline); chains are pills. Both expand on click.
    { selector: "node.group", style: { "border-style": "double", "border-width": 6, "border-color": p.muted } },
    {
      selector: "node.chain",
      style: {
        shape: "round-rectangle",
        width: 54,
        height: 20,
        "background-color": p.surface,
        "border-width": 2,
        "border-style": "dashed",
        "border-color": p.trail,
      },
    },
    {
      selector: "edge",
      style: {
        width: "data(width)",
        "line-color": p.trail,
        // Arrows mid-edge: they never hide under a node's label or pile up where many
        // edges meet, and the flow direction (left to right) stays clear.
        "target-arrow-shape": "none",
        "mid-target-arrow-shape": "triangle",
        "mid-target-arrow-color": p.trail,
        "arrow-scale": 0.9,
        "curve-style": "bezier",
        "control-point-step-size": 36,
        opacity: 0.8,
        label: "data(label)",
        "font-family": "Atkinson Hyperlegible Mono, ui-monospace, monospace",
        "font-size": 12,
        "min-zoomed-font-size": 7,
        color: p.ink,
        "text-rotation": "autorotate",
        "text-margin-y": "data(labelDy)" as never,
        "source-text-rotation": "autorotate",
        "source-text-offset": 84,
        "source-text-margin-y": "data(labelDy)" as never,
        "target-text-rotation": "autorotate",
        "target-text-offset": 84,
        "target-text-margin-y": "data(labelDy)" as never,
        "text-background-color": p.surface,
        "text-background-opacity": 0.92,
        "text-background-padding": "2px",
        "text-background-shape": "roundrectangle",
        "transition-property": "opacity, line-color, width",
        "transition-duration": 150,
      },
    },
    // Fans (3+ edges meeting at one node) are drawn as a comb: one trunk and a straight stub
    // per branch, so no line runs diagonally through the other branches' labels. The amount
    // sits on each branch's own stub (by each source of a fan-in, each target of a fan-out).
    {
      selector: "edge.fan-in, edge.fan-out",
      style: {
        "curve-style": "taxi",
        "taxi-direction": "horizontal",
        "taxi-turn-min-distance": 4,
        "target-arrow-shape": "triangle",
        "target-arrow-color": p.trail,
        "mid-target-arrow-shape": "none",
      },
    },
    { selector: "edge.fan-in, edge.fan-out", style: { "taxi-turn": "data(turn)" as never } },
    {
      selector: "edge.lbl-src",
      style: { label: "", "source-label": "data(label)", "source-text-offset": "data(stubOffset)" as never, "source-text-rotation": "none" },
    },
    {
      selector: "edge.lbl-tgt",
      style: { label: "", "target-label": "data(label)", "target-text-offset": "data(stubOffset)" as never, "target-text-rotation": "none" },
    },
    { selector: "edge.change", style: { "line-style": "dashed", "line-dash-pattern": [7, 4] } },
    // Value exchanged into another asset (into and out of a swap node): dotted.
    { selector: "edge.swap", style: { "line-style": "dashed", "line-dash-pattern": [2, 3] } },
    { selector: "edge.flat", style: { "text-rotation": "none" } },
    // Self-transfers loop over the top: arrows arrive from the left, labels sit below.
    { selector: "edge.loop", style: { label: "", "loop-direction": "0deg", "loop-sweep": "-50deg", "text-margin-y": -14 } },
    { selector: "edge.loop.hover, edge.loop:selected", style: { label: "data(label)" } },
    { selector: "edge.minor", style: { label: "" } },
    // Amounts on the selected lead's route are always shown.
    { selector: "edge.minor.hover, edge.minor.path, edge.minor:selected", style: { label: "data(label)" } },
    {
      selector: "edge.minor.fan-in.hover, edge.minor.fan-in.path, edge.minor.fan-in:selected",
      style: { label: "", "source-label": "data(label)", "source-text-offset": "data(stubOffset)" as never, "source-text-rotation": "none" },
    },
    {
      selector: "edge.minor.fan-out.hover, edge.minor.fan-out.path, edge.minor.fan-out:selected",
      style: { label: "", "target-label": "data(label)", "target-text-offset": "data(stubOffset)" as never, "target-text-rotation": "none" },
    },
    // Dimmed: shapes and lines fade, labels stay readable (at least 3:1 against the paper).
    { selector: "node.dim", style: { "background-opacity": 0.28, "border-opacity": 0.28, "text-opacity": 0.62 } },
    { selector: "edge.dim", style: { opacity: 1, "line-opacity": 0.22, "text-opacity": 0.62 } },
    {
      selector: "edge.path",
      style: {
        "line-color": p.amber,
        "mid-target-arrow-color": p.amber,
        "target-arrow-color": p.amber,
        opacity: 1,
        "z-index": 10,
      },
    },
    { selector: "node.path", style: { "border-color": p.amber, "border-width": 4, opacity: 1, "z-index": 10 } },
    { selector: "edge.hover", style: { opacity: 1, "line-opacity": 1, "text-opacity": 1, "z-index": 20 } },
    {
      selector: ":selected",
      style: { "overlay-color": p.amber, "overlay-opacity": 0.18, "overlay-padding": 6 },
    },
  ];
}

/**
 * The main route from the start to a report node (largest transfer at each step), as report
 * node and edge ids: what has to be drawn to show that node in context.
 */
export function routeToNode(view: AnyTrace, id: string): { nodes: Set<string>; edges: Set<string> } {
  const t = toTrace(view);
  const fwd = t.direction === "forward";
  const byId = new Map(t.graph.nodes.map((n) => [n.id, n]));
  const nodes = new Set([id]);
  const edges = new Set<string>();
  let cur = id;
  for (let i = 0; i < 500 && !byId.get(cur)?.seed; i++) {
    let best: MEdge | undefined;
    for (const e of t.graph.edges)
      if (e.source !== e.target && (fwd ? e.target : e.source) === cur && (!best || e.equiv > best.equiv)) best = e;
    if (!best) break;
    edges.add(best.id);
    const prev = fwd ? best.source : best.target;
    if (nodes.has(prev)) break;
    nodes.add(prev);
    cur = prev;
  }
  return { nodes, edges };
}

/** Report nodes matching a search (address, transaction id, name), best match first. */
export function findNodes(view: AnyTrace, query: string): MNode[] {
  const q = query.trim().toLowerCase();
  if (q.length < 4) return [];
  const score = (n: MNode) => {
    const ids = [n.address, n.txid].filter(Boolean).map((s) => s!.toLowerCase());
    if (ids.includes(q)) return 3;
    if (ids.some((s) => s.startsWith(q) || s.endsWith(q))) return 2;
    if (ids.some((s) => s.includes(q)) || n.label.toLowerCase().includes(q) || (n.entity ?? "").toLowerCase().includes(q))
      return 1;
    return 0;
  };
  return toTrace(view)
    .graph.nodes.map((n) => ({ n, s: score(n) }))
    .filter((x) => x.s > 0)
    .sort((a, b) => b.s - a.s || desc(max(a.n.equivIn, a.n.equivOut), max(b.n.equivIn, b.n.equivOut)))
    .map((x) => x.n);
}
