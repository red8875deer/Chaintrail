import { describe, expect, it } from "vitest";
import type { AccountTraceView } from "../api/types";
import synthetic from "../../fixtures/synthetic-eth_trace_forward.json";
import { toTrace } from "../lib/model";
import { nextTrace } from "./DetailsPanel";

describe("continuing a trace from a node", () => {
  it("always carries the share this trace followed there, and offers nothing for none", () => {
    const t = toTrace(synthetic as unknown as AccountTraceView);
    const nodes = t.graph.nodes.filter((n) => n.address && n.kind !== "swap");
    const offered = nodes.map((n) => nextTrace(t, n, undefined)).filter((x) => x !== null);
    expect(offered.length).toBeGreaterThan(0);
    for (const n of offered) expect(n.route.page === "atrace" && BigInt(n.route.params?.share ?? "0") > 0n).toBe(true);
    // With nothing traced into any address, no continuation would follow the whole transfer.
    const empty = {
      ...t,
      flows: t.flows.map((f) => ({ ...f, amount: 0n })),
      graph: { ...t.graph, edges: t.graph.edges.map((e) => ({ ...e, amount: 0n })) },
    };
    for (const n of nodes) expect(nextTrace(empty, n, undefined)).toBeNull();
  });
});
