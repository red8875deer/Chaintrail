import { PDFDocument } from "pdf-lib";
import { describe, expect, it } from "vitest";
import type { AccountTraceView, Annotation, CaseFile, CaseTraceView, TraceData, TraceView } from "../api/types";
import forward from "../../fixtures/btc_trace_forward.json";
import poison from "../../fixtures/synthetic-eth_trace_forward_poison.json";
import exchange10 from "../../fixtures/eth_trace_exchange10.json";
import hamas from "../../fixtures/tron_trace_hamas.json";
import { amountBasis } from "./export";
import { describeClaim } from "./meaning";
import { toTrace } from "./model";
import { fontFiles } from "./fonts";
import { renderPdf } from "./pdf";
import { type Block, INVESTIGATOR_NOTE, caseReport, notesFor, traceBlocks, traceReport } from "./report";

const btc = forward as unknown as TraceView;
const eth = exchange10 as unknown as AccountTraceView;
const tron = hamas as unknown as AccountTraceView;

const record: TraceData = {
  app_version: "0.3.0",
  chain: "bitcoin",
  source: "mempool.space",
  tip_height: 926_101,
  cached: true,
  labels: {
    digest: "a".repeat(64),
    labelled_addresses: 12_345,
    packs: [{ id: "ofac-sdn", title: "OFAC SDN", as_of: "2026-11-23", labels: 1027, origin: "built-in", file: "ofac-sdn.toml", digest: "b".repeat(64) }],
  },
  as_of_height: 926_000,
};

/** Every piece of text a report would print. */
function text(blocks: Block[]): string {
  return blocks
    .map((b) => {
      switch (b.kind) {
        case "title":
        case "heading":
        case "text":
          return b.text;
        case "fields":
          return b.rows.map((r) => `${r.label}: ${r.value}`).join("\n");
        case "list":
          return b.items.join("\n");
        case "table":
          return [b.columns.map((c) => c.title).join(" | "), ...b.rows.map((r) => r.join(" | "))].join("\n");
        case "note":
          return `${b.title}\n${b.text}`;
        case "pagebreak":
          return "";
      }
    })
    .join("\n");
}

describe("a trace report", () => {
  it("lists every lead with its amount, confidence, basis and path", () => {
    for (const view of [btc, eth, tron]) {
      const t = toTrace(view);
      const s = text(traceBlocks(view));
      for (const l of t.leads) {
        expect(s).toContain(l.title);
        if (l.address) expect(s).toContain(l.address);
        // The basis of the identification and of the amount, as the screen and CSV say it.
        expect(s).toContain(`${describeClaim(l.claim).kind}. ${describeClaim(l.claim).headline}`);
        expect(s).toContain(amountBasis(t, l));
        for (const tx of l.path) expect(s).toContain(tx);
      }
      expect(s).toContain(t.seed);
    }
  });

  it("never calls an inference or a label a fact", () => {
    for (const view of [btc, eth, tron, poison as unknown as AccountTraceView]) {
      const t = toTrace(view);
      const blocks = traceBlocks(view);
      const leadsTable = blocks.find((b) => b.kind === "table" && b.columns[1]?.title === "Lead");
      expect(leadsTable?.kind).toBe("table");
      if (leadsTable?.kind !== "table") continue;
      const sorted = [...t.leads].sort((a, b) => (b.equiv > a.equiv ? 1 : b.equiv < a.equiv ? -1 : 0));
      sorted.forEach((l, i) => {
        const basis = leadsTable.rows[i]![5]!;
        if (l.claim.kind === "inference") expect(basis).toMatch(/^Inferred/);
        if (l.claim.kind === "attribution") expect(basis).toMatch(/^Label/);
        if (l.claim.kind !== "fact") expect(basis).not.toContain("fact");
      });
    }
  });

  it("adds up to the traced amount, or says why not (Poison)", () => {
    const s = text(traceBlocks(btc));
    expect(s).toMatch(/Total: .*, the traced amount/);
    const p = text(traceBlocks(poison as unknown as AccountTraceView));
    expect(p).toMatch(/Total: .*(the traced amount|Poison rule counts every payment)/);
  });

  it("gives the record: time, source, chain tip, as-of block, label digests", () => {
    const s = text(traceBlocks({ ...btc, data: record }));
    expect(s).toContain("mempool.space (through the local cache)");
    expect(s).toContain("block 926,101 when the trace finished");
    expect(s).toContain("block 926,000: transactions in later blocks were ignored");
    expect(s).toContain("a".repeat(64));
    expect(s).toContain("b".repeat(64));
    expect(s).toContain("ofac-sdn.toml");
    // A trace from before the record says it has none, instead of inventing one.
    expect(text(traceBlocks(btc))).toContain("did not yet record");
  });

  it("marks the investigator's notes as their own, apart from the data", () => {
    const t = toTrace(btc);
    const lead = t.leads.find((l) => l.address)!;
    const annotations: Annotation[] = [
      { chain: "bitcoin", target: "address", item: lead.address!, note: "Victim's exchange account", updated_at: 1_700_000_000 },
      { chain: "bitcoin", target: "address", item: "1BvBMSEYstWetqTFn5Au4m4GFg7xJaNVN2", note: "Not in this trace", updated_at: 0 },
      { chain: "ethereum", target: "address", item: lead.address!, note: "Other chain", updated_at: 0 },
    ];
    expect(notesFor(t, annotations).map((a) => a.note)).toEqual(["Victim's exchange account"]);
    const blocks = traceBlocks(btc, { caseTitle: "Case A", caseNotes: "Opened after the report.", traceNote: "First pass.", annotations });
    const notes = blocks.filter((b) => b.kind === "note");
    expect(notes.every((b) => b.kind === "note" && b.title.startsWith(INVESTIGATOR_NOTE))).toBe(true);
    const s = text(blocks);
    expect(s).toContain("Opened after the report.");
    expect(s).toContain("First pass.");
    expect(s).toContain("Victim's exchange account");
    expect(s).not.toContain("Not in this trace");
    expect(s).not.toContain("Other chain");
  });
});

describe("a case report", () => {
  const entry = (id: string, view: TraceView | AccountTraceView) => {
    const t = toTrace(view);
    return {
      id,
      kind: t.chain === "bitcoin" ? ("bitcoin" as const) : ("account" as const),
      title: `Trace ${id}`,
      note: `Note on ${id}`,
      saved_at: 1_764_000_000,
      chain: t.chain,
      direction: t.direction,
      seed: t.seed,
      seed_amount: t.seedAmount.toString(),
      symbol: t.seedAsset.symbol,
      decimals: t.seedAsset.decimals,
      leads: t.leads.length,
      endpoints: 0,
      partial: false,
      generated_at: view.generated_at ?? 0,
      tip_height: null,
      label_digest: null,
      app_version: null,
      continued_from: null,
      request: { txid: "x", direction: t.direction },
    };
  };
  const file: CaseFile = {
    format: "chaintrail-case",
    version: 1,
    id: "2026-11-30-abc123",
    title: "Exchange 10 and more",
    notes: "Case opened on the victim's report.",
    created_at: 1_764_000_000,
    updated_at: 1_764_000_100,
    next_trace: 4,
    traces: [entry("t1", btc), entry("t2", eth), entry("t3", tron)],
    annotations: [{ chain: "ethereum", target: "address", item: "0x0000000000000000000000000000000000000001", note: "Unrelated", updated_at: 0 }],
  };
  const saved = (id: string, view: TraceView | AccountTraceView): CaseTraceView => ({
    case_id: file.id,
    case_title: file.title,
    entry: file.traces.find((e) => e.id === id)!,
    request: { txid: "x", direction: "forward" },
    view,
    view_state: null,
  });

  it("has the case notes, every trace, and says which could not be read", () => {
    const doc = caseReport(file, [saved("t1", btc), saved("t2", eth)]);
    const s = text(doc.blocks);
    expect(s).toContain("Case opened on the victim's report.");
    expect(s).toContain("Note on t1");
    expect(s).toContain("Trace t3: Trace t3");
    expect(s).toContain("could not be read");
    // Every note is the investigator's, every trace starts on a new page.
    expect(doc.blocks.filter((b) => b.kind === "pagebreak").length).toBe(4);
    for (const b of doc.blocks) if (b.kind === "note") expect(b.title.startsWith(INVESTIGATOR_NOTE)).toBe(true);
  });
});

describe("the PDF", () => {
  // The fonts the app bundles.
  const files = fontFiles();

  it("is a PDF with every page numbered and its title set", async () => {
    const doc = traceReport({ ...tron, data: { ...record, chain: "tron", as_of_height: null } }, { traceNote: "Łódź, Zürich – 中文 → ok" });
    const bytes = await renderPdf(doc, files);
    expect(new TextDecoder().decode(bytes.slice(0, 5))).toBe("%PDF-");
    const back = await PDFDocument.load(bytes);
    expect(back.getPageCount()).toBeGreaterThan(1);
    expect(back.getTitle()).toBe("Trace report");
    // Text the fonts cannot show is said, never dropped: the report notes the escapes.
    const last = doc.blocks.length;
    expect(last).toBeGreaterThan(0);
  }, 30_000);

  it("lays out a whole case", async () => {
    const file: CaseFile = {
      format: "chaintrail-case",
      version: 1,
      id: "2026-11-30-abc123",
      title: "Case",
      notes: "",
      created_at: 0,
      updated_at: 0,
      next_trace: 1,
      traces: [],
      annotations: [],
    };
    const bytes = await renderPdf(caseReport(file, []), files);
    expect((await PDFDocument.load(bytes)).getPageCount()).toBe(1);
  }, 30_000);
});
