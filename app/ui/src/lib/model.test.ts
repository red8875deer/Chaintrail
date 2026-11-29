import { describe, expect, it } from "vitest";
import type { AccountTraceView, TraceView } from "../api/types";
import ethForward from "../../fixtures/synthetic-eth_trace_forward.json";
import ethPoison from "../../fixtures/synthetic-eth_trace_forward_poison.json";
import ethBackward from "../../fixtures/synthetic-eth_trace_backward.json";
import tronForward from "../../fixtures/synthetic-tron_trace_forward.json";
import tronBackward from "../../fixtures/synthetic-tron_trace_backward.json";
import btcForward from "../../fixtures/btc_trace_forward.json";
import tronHamas from "../../fixtures/tron_trace_hamas.json";
import { leadsCsv } from "./export";
import { buildDisplay, displayPath, leadPath, leadSpine, nodeForLead } from "./graph";
import { nodeStyleKey } from "./meaning";
import { assetKey, certainPart, fromAccount, fromBtc, isAllocated, isCertain, nodeAmountText, toTrace } from "./model";

const views: [string, AccountTraceView][] = [
  ["Ethereum forward with a swap", ethForward as unknown as AccountTraceView],
  ["Ethereum forward, Poison", ethPoison as unknown as AccountTraceView],
  ["Ethereum backward through a swap", ethBackward as unknown as AccountTraceView],
  ["Tron forward", tronForward as unknown as AccountTraceView],
  ["Tron backward to newly issued USDT", tronBackward as unknown as AccountTraceView],
];

const opts = (keep = new Set<string>(), keepEdges = new Set<string>()) => ({
  minShareBp: 0,
  simplify: true,
  expanded: new Set<string>(),
  keep,
  keepEdges,
});

describe.each(views)("account trace model: %s", (_, view) => {
  const t = fromAccount(view);

  it("keeps every amount exact (decimal strings to BigInt)", () => {
    expect(t.seedAmount).toBe(BigInt(view.report.seed_amount));
    view.report.leads.forEach((l, i) => {
      expect(t.leads[i]!.amount).toBe(BigInt(l.amount));
      expect(t.leads[i]!.equiv).toBe(BigInt(l.seed_equivalent));
      expect(t.leads[i]!.asset.symbol).toBe(l.asset.symbol);
    });
  });

  it("accounts for the traced amount: leads + fees + small branches (seed equivalents)", () => {
    const leads = t.leads.reduce((s, l) => s + l.equiv, 0n);
    expect(leads + t.fees + t.belowThreshold - t.overAllocated).toBe(t.seedAmount);
  });

  it("links every node to the start and draws every edge between drawn nodes", () => {
    const d = buildDisplay(t, opts());
    expect(d.unlinked).toBe(0);
    expect(d.nodeOf.size + d.hidden).toBe(d.total);
    const nodes = new Set(d.elements.filter((e) => e.group === "nodes").map((e) => String(e.data.id)));
    for (const e of d.elements.filter((e) => e.group === "edges")) {
      expect(nodes.has(String(e.data.source))).toBe(true);
      expect(nodes.has(String(e.data.target))).toBe(true);
    }
    expect(t.graph.nodes.filter((n) => n.seed)).toHaveLength(1);
  });

  it("puts every lead on a node of its asset, and draws its main route when selected", () => {
    t.leads.forEach((lead, i) => {
      const n = nodeForLead(t, i)!;
      expect(n, lead.title).toBeDefined();
      expect(n.address).toBe(lead.address);
      expect(assetKey(n.asset!)).toBe(assetKey(lead.asset));
      const spine = leadSpine(t, i);
      const d = buildDisplay(t, opts(spine.nodes, spine.edges));
      expect(d.nodeOf.get(n.id)).toBe(n.id);
      const drawn = new Set(d.elements.filter((e) => e.group === "edges").map((e) => String(e.data.id)));
      displayPath(d, leadPath(t, i)).edges.forEach((e) => expect(drawn.has(e)).toBe(true));
    });
  });

  it("labels a line with its asset when it differs from the point it leaves (out of a swap)", () => {
    const d = buildDisplay(t, opts());
    const nodes = new Map(t.graph.nodes.map((n) => [n.id, n]));
    for (const e of d.elements.filter((e) => e.group === "edges")) {
      const from = nodes.get(String(e.data.source));
      const label = String(e.data.label);
      if (from?.kind === "swap") expect(label).toMatch(/ (USDT|ETH|TRX)/);
      else if (from) expect(label).not.toMatch(/[A-Z]{3}/);
    }
    // Every point says its asset with its amount.
    for (const n of d.elements.filter((e) => e.group === "nodes")) expect(String(n.data.label)).toMatch(/ (USDT|ETH|TRX)/);
  });

  it("exports one CSV row per lead with its asset and the rule, plus fees and small branches", () => {
    const csv = leadsCsv(t).trim().split("\r\n");
    expect(csv[0]).toContain("asset,asset_contract,amount,seed_equivalent,seed_asset");
    expect(csv[0]).toContain("allocation_rule");
    const extra = (t.fees > 0n ? 1 : 0) + (t.belowThreshold > 0n ? 1 : 0) + (t.overAllocated > 0n ? 1 : 0);
    expect(csv).toHaveLength(t.leads.length + 1 + extra);
  });
});

describe("swaps", () => {
  it("forward: the address gives USDT to a swap node and gets ETH back, as two nodes", () => {
    const t = fromAccount(ethForward as unknown as AccountTraceView);
    const swaps = t.graph.nodes.filter((n) => n.kind === "swap");
    expect(swaps).toHaveLength(1);
    const s = swaps[0]!;
    expect(s.swap!.gave.map((x) => x.asset.symbol)).toEqual(["USDT"]);
    expect(s.swap!.got.map((x) => x.asset.symbol)).toEqual(["ETH"]);
    expect(s.label).toMatch(/^Swap via Example DEX/);
    const into = t.graph.edges.filter((e) => e.target === s.id);
    const out = t.graph.edges.filter((e) => e.source === s.id);
    expect(into).toHaveLength(1);
    expect(out).toHaveLength(1);
    const before = t.graph.nodes.find((n) => n.id === into[0]!.source)!;
    const after = t.graph.nodes.find((n) => n.id === out[0]!.target)!;
    expect(before.address).toBe(after.address);
    expect(before.asset?.symbol).toBe("USDT");
    expect(after.asset?.symbol).toBe("ETH");
    // The seed equivalent flows through unchanged; the amounts change asset.
    expect(into[0]!.equiv).toBe(out[0]!.equiv);
    expect(nodeAmountText(s, 0n)).toMatch(/USDT → .* ETH$/);
    // The contracts it went through are not drawn as dead ends.
    for (const c of s.swap!.contracts) expect(t.graph.nodes.some((n) => n.id === c)).toBe(false);
  });

  it("backward: the address gave ETH for the USDT it paid; the exchange is drawn once per asset", () => {
    const t = fromAccount(ethBackward as unknown as AccountTraceView);
    const s = t.graph.nodes.find((n) => n.kind === "swap")!;
    // Named from the labelled pool that paid the USDT.
    // Named, as forward, from the contract the address paid (the report's `swap`).
    expect(s.label).toMatch(/^Swap via Example DEX router/);
    expect(s.swap!.gave.map((x) => x.asset.symbol)).toEqual(["ETH"]);
    expect(s.swap!.got.map((x) => x.asset.symbol)).toEqual(["USDT"]);
    const exchange = t.graph.nodes.filter((n) => n.entity?.startsWith("Example Exchange"));
    expect(exchange.map((n) => n.asset?.symbol).sort()).toEqual(["ETH", "USDT"]);
    // The traced payment is drawn at the right end, from the sender to the recipient.
    const seed = t.graph.edges.find((e) => e.role.role === "seed")!;
    expect(t.graph.nodes.find((n) => n.id === seed.target)!.seed).toBe(true);
    expect(seed.amount).toBe(t.seedAmount);
  });
});

describe("rules and origins", () => {
  it("marks every amount of a Poison trace as an upper bound", () => {
    const t = fromAccount(ethPoison as unknown as AccountTraceView);
    expect(t.rule).toBe("poison");
    expect(t.leads.every((l) => isAllocated(t, l))).toBe(true);
    // No amount of a Poison trace is presented as an on-chain fact (the model makes sure of it
    // even for a report that calls one so; the engine no longer does).
    const view = ethPoison as unknown as AccountTraceView;
    expect(view.report.leads.some((l) => l.claim.kind === "fact")).toBe(false);
    expect(t.leads.every((l) => l.claim.kind !== "fact" && l.confidence !== "certain")).toBe(true);
    // Upper bounds: the amounts in the seed asset are more than their seed equivalents.
    const same = t.leads.filter((l) => assetKey(l.asset) === assetKey(t.seedAsset));
    expect(same.reduce((s, l) => s + l.amount, 0n)).toBeGreaterThan(same.reduce((s, l) => s + l.equiv, 0n));
  });

  it("ends backward at newly issued tokens, drawn as an origin (not mining)", () => {
    const t = fromAccount(tronBackward as unknown as AccountTraceView);
    const i = t.leads.findIndex((l) => l.title === "Newly issued USDT" && l.kind.kind === "mined");
    expect(i).toBeGreaterThanOrEqual(0);
    const n = nodeForLead(t, i)!;
    expect(n.label).toBe("Newly issued USDT");
    expect(nodeStyleKey(n)).toBe("origin");
  });

  it("keeps the name of an address credited without a transfer (funds also passed through it)", () => {
    const t = fromAccount(ethBackward as unknown as AccountTraceView);
    const i = t.leads.findIndex((l) => l.title === "Credited without a transfer");
    const n = nodeForLead(t, i)!;
    expect(n.label).not.toMatch(/Credited/);
    expect(n.equivOut).toBeGreaterThan(0n);
  });
});

describe("Bitcoin through the same model", () => {
  it("keeps sats as both amount and equivalent, and caches the conversion", () => {
    const v = btcForward as unknown as TraceView;
    const t = fromBtc(v);
    expect(t.seedAmount).toBe(BigInt(v.report.seed_amount));
    expect(t.leads.every((l, i) => l.amount === BigInt(v.report.leads[i]!.amount) && l.equiv === l.amount)).toBe(true);
    expect(toTrace(v)).toBe(toTrace(v));
  });
});

describe("amounts certain whatever the rule (real Hamas case: dust reached TP36)", () => {
  const t = fromAccount(tronHamas as unknown as AccountTraceView);
  const at = (a: string) => t.leads.find((l) => l.address === a)!;

  it("says how much of an allocated amount is certain", () => {
    // 23,605.965105 USDT pro-rata after dust; at least 23,605.965029 whatever the rule.
    const tp37 = at("TKmyTRdBaKXviN5MCJHD7nvfmoSTQ6zzmS");
    expect(tp37.mixed_in).not.toBeNull();
    expect(isAllocated(t, tp37)).toBe(true);
    expect(certainPart(tp37)).toBe(23_605_965_029n);
    const csv = leadsCsv(t);
    expect(csv).toContain("at least 23605.965029 USDT of it whatever the rule");
  });

  it("treats a fully certain amount as a fact", () => {
    const other = at("TBqMnLpeUFNMtHvxRXfWnmejTUHGVjtQia");
    expect(isCertain(other)).toBe(true);
    expect(isAllocated(t, other)).toBe(false);
    expect(certainPart(other)).toBeNull();
    // Even with a recorded mixing point, an amount that is all certain is not an allocation.
    expect(isAllocated(t, { ...other, mixed_in: "x" })).toBe(false);
  });

  it("treats an unknown bound (older reports) as before", () => {
    const tp37 = at("TKmyTRdBaKXviN5MCJHD7nvfmoSTQ6zzmS");
    expect(isAllocated(t, { ...tp37, certain: null })).toBe(true);
    expect(certainPart({ ...tp37, certain: null })).toBeNull();
  });
});
