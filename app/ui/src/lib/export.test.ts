import { describe, expect, it } from "vitest";
import type { StatusView, TraceView } from "../api/types";
import forward from "../../fixtures/btc_trace_forward.json";
import status from "../../fixtures/status.json";
import { groupLeads } from "../components/LeadsPanel";
import { leadsCsv, leadsCsvWithProvenance, partialNotes, plainBtc, plainShare, provenance } from "./export";

const view = forward as unknown as TraceView;

describe("exports carry provenance", () => {
  const meta = provenance(view, status as unknown as StatusView, new Date(Date.UTC(2026, 10, 27, 3, 0)));

  it("says when, with what and how the trace was made", () => {
    expect(meta.generated_at).toBe("2026-11-27 03:00 UTC");
    expect(meta.app_version).toBe((status as StatusView).version);
    expect(meta.settings).toContain(view.report.seed);
    expect(meta.settings).toContain(`max hops ${view.report.config.max_hops}`);
  });

  it("has the header on the first row, plain numbers, and provenance on every row", () => {
    const csv = leadsCsvWithProvenance(view, meta);
    const lines = csv.trim().split("\r\n");
    expect(lines[0]).toMatch(/^lead,kind,category,/);
    expect(lines[0]).toContain("generated_utc");
    const extra = (view.report.stats.fees > 0 ? 1 : 0) + (view.report.stats.below_threshold > 0 ? 1 : 0);
    expect(lines.length).toBe(view.report.leads.length + 1 + extra);
    // Every lead row names its full path, the time and the trace it came from.
    for (const l of view.report.leads) expect(csv).toContain(l.path.join(" > "));
    for (const row of lines.slice(1)) expect(row).toContain("2026-11-27 03:00 UTC");
    // Without provenance the rows are the same, minus its columns.
    expect(leadsCsv(view).trim().split("\r\n").length).toBe(lines.length);
  });

  it("adds up to the traced amount", () => {
    const rows = leadsCsv(view).trim().split("\r\n").slice(1);
    const sats = rows.reduce((s, row) => {
      const m = /,(\d+)\.(\d{8}),/.exec(row);
      return s + (m ? Number(m[1]) * 100_000_000 + Number(m[2]) : 0);
    }, 0);
    expect(sats).toBe(view.report.seed_amount);
  });

  it("writes amounts and shares as plain numbers", () => {
    expect(plainBtc(6_936_902_357_000)).toBe("69369.02357000");
    expect(plainBtc(1)).toBe("0.00000001");
    expect(plainShare(1, 3)).toBe("0.333333");
    expect(plainShare(5, 5)).toBe("1.000000");
    expect(plainShare(0, 0)).toBe("0.000000");
  });
});

describe("exports say what the trace was made with", () => {
  it("takes the chain tip and label data from the trace's own record", () => {
    const v = JSON.parse(JSON.stringify(view)) as TraceView;
    v.generated_at = Date.UTC(2026, 10, 20, 12, 0) / 1000;
    v.data = {
      app_version: "0.2.9",
      chain: "bitcoin",
      source: "mempool.space",
      tip_height: 925_000,
      cached: true,
      labels: { digest: "ab".repeat(32), labelled_addresses: 10, packs: [] },
    };
    const meta = provenance(v, status as unknown as StatusView, new Date(Date.UTC(2026, 10, 27, 3, 0)));
    // The trace's version and source, not the app's at export time.
    expect(meta.app_version).toBe("0.2.9");
    expect(meta.data_source).toBe("mempool.space");
    expect(meta.chain_tip).toBe(925_000);
    expect(meta.traced_at).toBe("2026-11-20 12:00 UTC");
    expect(meta.label_data).toEqual({ packs: 0, labelled_addresses: 10, digest: "ab".repeat(32) });
    const csv = leadsCsvWithProvenance(v, meta);
    // Cells with commas are quoted.
    const split = (line: string) => [...line.matchAll(/("(?:[^"]|"")*"|[^,]*)(,|$)/g)].map((m) => m[1]!.replace(/^"|"$/g, "")).slice(0, -1);
    const [head, first] = csv.split("\r\n");
    const cols = split(head!);
    const cells = split(first!);
    expect(cells.length).toBe(cols.length);
    expect(cells[cols.indexOf("chain_tip_height")]).toBe("925000");
    expect(cells[cols.indexOf("label_data_sha3")]).toBe("ab".repeat(32));
    expect(cells[cols.indexOf("traced_utc")]).toBe("2026-11-20 12:00 UTC");
  });

  it("falls back to the app's status for traces made before the record", () => {
    const meta = provenance(view, status as unknown as StatusView);
    expect(meta.chain_tip).toBeNull();
    expect(meta.label_data?.digest).toBeUndefined();
  });
});

describe("partial and labelled results are never lost in exports", () => {
  const copy = (): TraceView => JSON.parse(JSON.stringify(view)) as TraceView;

  it("a complete trace has no partial notes", () => {
    expect(partialNotes(view)).toEqual([]);
  });

  it("a stopped trace says so in the notes, the CSV and the provenance", () => {
    const v = copy();
    v.report.leads[0]!.kind = { kind: "unexplored", stop: { reason: "stopped" } };
    v.report.leads[1 % v.report.leads.length]!.kind = { kind: "unexplored", stop: { reason: "error", detail: "timeout" } };
    const notes = partialNotes(v);
    expect(notes[0]).toMatch(/^PARTIAL RESULTS: the trace was stopped early/);
    if (v.report.leads.length > 1) expect(notes[1]).toMatch(/^INCOMPLETE: 1 branch/);
    const meta = provenance(v, status as unknown as StatusView);
    expect(meta.notes[0]).toBe(notes[0]);
    const csv = leadsCsvWithProvenance(v, meta);
    for (const row of csv.trim().split("\r\n").slice(1)) expect(row).toContain("PARTIAL RESULTS");
  });

  it("lists the labels on a lead's own address", () => {
    const v = copy();
    const lead = v.report.leads.find((l) => l.address)!;
    v.report.labels_seen = [
      {
        address: lead.address!,
        entity: "Example Person",
        category: "sanctioned",
        claim: { kind: "attribution", source: "ofac-sdn", confidence: "high", as_of: null },
      },
    ];
    const csv = leadsCsv(v);
    expect(csv.split("\r\n")[0]).toContain("address_labels");
    expect(csv).toContain("Example Person (Sanctioned, ofac-sdn)");
  });

  it("groups leads with the same outcome at one address", () => {
    const v = copy();
    const base = v.report.leads[0]!;
    const list = [0, 1, 2].map((index) => ({ lead: { ...base, amount: 10 + index }, index }));
    const other = { lead: { ...base, title: "Something else" }, index: 3 };
    const groups = groupLeads([...list, other]);
    expect(groups).toHaveLength(2);
    expect(groups[0]!.members).toHaveLength(3);
    expect(groups[0]!.amount).toBe(33);
  });
});
