// Exports: the full report (JSON), leads (CSV) and the graph (PNG).

import { call, isDesktop } from "../api/client";
import type { StatusView, TraceView } from "../api/types";
import { csvCell, formatBtc, formatShare, formatUtc } from "./format";
import { categoryName, describeClaim, leadKindName } from "./meaning";

/**
 * Saves a file and says where it went. The desktop app asks where to save it (a save
 * dialog opening in Downloads); a browser downloads it.
 */
async function download(name: string, data: BlobPart, type: string): Promise<string> {
  const blob = new Blob([data], { type });
  if (isDesktop) {
    const { invoke } = await import("@tauri-apps/api/core");
    const bytes = Array.from(new Uint8Array(await blob.arrayBuffer()));
    const path = await invoke<string | null>("save_export", { req: { name, bytes } });
    return path ? `Saved to ${path}` : "Not saved (cancelled).";
  }
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
  return `Downloaded ${name} (see your browser's downloads).`;
}

/** What makes a trace incomplete: stopped early, or branches lost to data errors. */
export function partialNotes(view: TraceView): string[] {
  const leads = view.report.leads;
  const open = (reason: string) =>
    leads.filter((l) => l.kind.kind === "unexplored" && l.kind.stop.reason === reason);
  const sum = (ls: typeof leads) => ls.reduce((a, l) => a + l.amount, 0);
  const notes: string[] = [];
  const stopped = open("stopped");
  if (stopped.length > 0)
    notes.push(
      `PARTIAL RESULTS: the trace was stopped early; ${stopped.length} branch${stopped.length === 1 ? "" : "es"} (${formatBtc(sum(stopped), 8)} BTC, ${formatShare(sum(stopped), view.report.seed_amount)} of the traced amount) were still open.`,
    );
  const errors = open("error");
  if (errors.length > 0)
    notes.push(
      `INCOMPLETE: ${errors.length} branch${errors.length === 1 ? "" : "es"} (${formatBtc(sum(errors), 8)} BTC) could not be followed because of data errors; trace again to retry them.`,
    );
  return notes;
}

function baseName(view: TraceView): string {
  const parts = view.report.seed.split(/[^0-9a-zA-Z]+/).filter(Boolean);
  const seed = [parts[0]?.slice(0, 16), ...parts.slice(1).map((p) => p.slice(0, 12))].filter(Boolean).join("-");
  return `chaintrail-${view.report.direction}-${seed}`;
}

/** Who made an export, when, from what data and with which settings. */
export interface Provenance {
  generated_at: string;
  app: string;
  app_version: string | null;
  data_source: string | null;
  label_data: { packs: number; labelled_addresses: number } | null;
  settings: string;
  notes: string[];
}

async function status(): Promise<StatusView | null> {
  try {
    return await call("status", {});
  } catch {
    return null;
  }
}

/** The trace's settings in words, e.g. "forward from …, max hops 8, …". */
export function settingsText(view: TraceView): string {
  const r = view.report;
  const c = r.config;
  const parts = [
    `${r.direction} from ${r.seed}`,
    `traced amount ${formatBtc(r.seed_amount, 8)} BTC`,
    `max hops ${c.max_hops}`,
    `max transactions ${c.max_txs}`,
    `branches under ${formatBtc(r.min_amount, 8)} BTC not followed`,
    `address checks ${c.check_addresses ? "on" : "off"}`,
    `allocation ${r.allocation}`,
  ];
  if (c.seed_share !== null && c.seed_share !== undefined)
    parts.push(
      c.continued_from
        ? `continued from the trace of ${c.continued_from}, following only its share of the seed`
        : `continued from an earlier trace, following only its share of the seed`,
    );
  else if (c.continued_from) parts.push(`continued from the trace of ${c.continued_from}`);
  if (c.mixed_in) parts.push(`funds already mixed in ${c.mixed_in}`);
  return parts.join("; ");
}

export function provenance(view: TraceView, s: StatusView | null, generated = new Date()): Provenance {
  return {
    generated_at: formatUtc(generated.getTime() / 1000),
    app: "ChainTrail",
    app_version: s?.version ?? null,
    data_source: s?.provider ?? null,
    label_data: s ? { packs: s.packs, labelled_addresses: s.labelled_addresses } : null,
    settings: settingsText(view),
    notes: [
      ...partialNotes(view),
      "Leads are leads, not proof: anything inferred or taken from a label is marked as such.",
      "Where traced funds were mixed with other funds, amounts are pro-rata shares (see mixed_in on each lead).",
    ],
  };
}

export async function exportJson(view: TraceView): Promise<string> {
  const meta = provenance(view, await status());
  return download(`${baseName(view)}.json`, JSON.stringify({ chaintrail_export: meta, ...view }, null, 2), "application/json");
}

/** Sats as a plain BTC number for data tools: no digit grouping, 8 decimals. */
export function plainBtc(sats: number): string {
  const v = BigInt(Math.trunc(sats));
  const neg = v < 0n;
  const a = neg ? -v : v;
  return `${neg ? "-" : ""}${a / 100_000_000n}.${(a % 100_000_000n).toString().padStart(8, "0")}`;
}

/** A share as a plain fraction with 6 decimals ("0.777100"), from integers only. */
export function plainShare(part: number, total: number): string {
  if (total <= 0) return "0.000000";
  const millionths = (BigInt(Math.trunc(part)) * 2_000_000n + BigInt(Math.trunc(total))) / (2n * BigInt(Math.trunc(total)));
  return `${millionths / 1_000_000n}.${(millionths % 1_000_000n).toString().padStart(6, "0")}`;
}

/**
 * One row per lead, header on the first row, plain numbers (no digit grouping, shares as
 * fractions) so data tools and spreadsheets read it directly. With `meta`, every row also
 * says when, with what and how the trace was made.
 */
export function leadsCsv(view: TraceView, meta?: Provenance): string {
  const r = view.report;
  const header = [
    "lead",
    "kind",
    "category",
    "address",
    "transaction",
    "amount_btc",
    "share_of_traced",
    "hops",
    "first_seen_utc",
    "confidence",
    "basis",
    "amount_basis",
    "coin",
    "path",
    "largest_transfer",
    "all_transactions",
    "evidence_or_source",
    "address_labels",
    ...(meta ? ["generated_utc", "app_version", "data_source", "trace_settings", "trace_status"] : []),
  ];
  // Labels on a lead's own address (a sanctioned person's deposit at an exchange, say), so
  // a records request built from the CSV does not lose them.
  const labelsOf = (l: (typeof r.leads)[number]) =>
    l.address
      ? r.labels_seen
          .filter((s) => s.address.value === l.address!.value)
          .map(
            (s) =>
              `${s.entity} (${categoryName(s.category)}${s.claim.kind === "attribution" ? `, ${s.claim.source}` : ""})`,
          )
          .join(" | ")
      : "";
  const status = partialNotes(view).join(" ") || "complete within its limits";
  // Every transfer into an endpoint address (forward) or out of a source (backward), oldest
  // first: the lead's own transaction is on its shortest route, which can be a small test
  // payment before the main deposit.
  const forward = r.direction === "forward";
  const transfers = (l: (typeof r.leads)[number]) => {
    if (l.kind.kind !== "endpoint" || !l.address) return "";
    const a = l.address.value;
    const seen = new Map<string, number>();
    for (const f of r.flows)
      if ((forward ? f.to?.value : f.from?.value) === a && !seen.has(f.txid)) seen.set(f.txid, f.time ?? Infinity);
    return [...seen].sort((x, y) => x[1] - y[1]).map(([t]) => t).join(" ");
  };
  // The transfer that carried most of an endpoint's amount (the lead's own transaction is on
  // its shortest route, which may be a small test payment).
  const largest = (l: (typeof r.leads)[number]) => {
    if (l.kind.kind !== "endpoint" || !l.address) return "";
    const a = l.address.value;
    const by = new Map<string, number>();
    for (const f of r.flows)
      if ((forward ? f.to?.value : f.from?.value) === a) by.set(f.txid, (by.get(f.txid) ?? 0) + f.amount);
    return [...by].sort((x, y) => y[1] - x[1])[0]?.[0] ?? "";
  };
  const rows = r.leads.map((l) => {
    const c = describeClaim(l.claim);
    return [
      l.title,
      leadKindName(l.kind),
      l.category ? categoryName(l.category) : "",
      l.address?.value ?? "",
      l.txid ?? "",
      plainBtc(l.amount),
      plainShare(l.amount, r.seed_amount),
      l.hops,
      l.first_time !== null ? formatUtc(l.first_time) : "",
      l.confidence,
      c.kind,
      l.mixed_in ? `pro-rata share (funds mixed in ${l.mixed_in})` : "on-chain (unmixed)",
      l.txid && l.vout !== null && l.vout !== undefined ? `${l.txid}:${l.vout}` : "",
      l.path.join(" > "),
      largest(l),
      transfers(l),
      [...c.evidence, c.url ?? ""].filter(Boolean).join(" | "),
      labelsOf(l),
      ...(meta
        ? [
            meta.generated_at,
            meta.app_version ?? "",
            `${meta.data_source ?? "unknown source"}${meta.label_data ? `; labels: ${meta.label_data.packs} packs, ${meta.label_data.labelled_addresses} addresses` : ""}`,
            meta.settings,
            status,
          ]
        : []),
    ];
  });
  // What is not a lead, so the amounts add up to the traced amount.
  const extra = (name: string, amount: number, why: string) => {
    const row: (string | number)[] = new Array(header.length).fill("");
    row[0] = name;
    row[1] = "not a lead";
    row[5] = plainBtc(amount);
    row[6] = plainShare(amount, r.seed_amount);
    row[header.indexOf("evidence_or_source")] = why;
    if (meta)
      row.splice(header.length - 5, 5, meta.generated_at, meta.app_version ?? "", meta.data_source ?? "", meta.settings, status);
    return row;
  };
  if (r.stats.below_threshold > 0)
    rows.push(
      extra(
        "Small branches not followed",
        r.stats.below_threshold,
        `branches under ${plainBtc(r.min_amount)} BTC; the largest are listed with their coins in the JSON export (small_branches)`,
      ),
    );
  if (r.stats.fees > 0) rows.push(extra("Fees", r.stats.fees, "transaction fees paid from the traced funds (and rounding)"));
  return [header, ...rows].map((row) => row.map(csvCell).join(",")).join("\r\n") + "\r\n";
}

/** The CSV with provenance columns on every row. */
export function leadsCsvWithProvenance(view: TraceView, meta: Provenance): string {
  return leadsCsv(view, meta);
}

export async function exportCsv(view: TraceView): Promise<string> {
  const s = await status();
  // A byte-order mark so spreadsheet programs read the file as UTF-8 ("Zürich").
  const csv = leadsCsvWithProvenance(view, provenance(view, s));
  return download(`${baseName(view)}-leads.csv`, "\uFEFF" + csv, "text/csv;charset=utf-8");
}

/** Leads listed under the graph in the PNG; the rest are in the CSV and JSON. */
const PNG_LEADS = 15;

/** Saves the graph image with a header (what was traced, when, what is hidden, whether it
 * is complete) and the largest leads; `null` if there is nothing to save. */
export function exportPng(view: TraceView, dataUrl: string, drawnNote: string): Promise<string> | null {
  const data = dataUrl.split(",")[1] ?? "";
  if (!data) return null;
  return (async () => {
    const meta = provenance(view, await status());
    const img = new Image();
    img.src = dataUrl;
    await img.decode();
    const r = view.report;
    const leads = r.leads
      .map((l, i) => ({ l, i }))
      .sort((a, b) => b.l.amount - a.l.amount)
      .slice(0, PNG_LEADS);
    const lines = [
      `ChainTrail trace: ${r.direction} from ${r.seed}`,
      `Traced amount ${formatBtc(r.seed_amount, 8)} BTC. Generated ${meta.generated_at}${meta.app_version ? ` with ChainTrail ${meta.app_version}` : ""}${meta.data_source ? ` from ${meta.data_source}` : ""}. Settings: ${meta.settings}.`,
      ...partialNotes(view),
      drawnNote,
      "Leads are leads, not proof. Amounts after mixing are pro-rata shares. Dashed outline: identified by inference. Outer ring: named from a third-party label.",
      `Largest leads (${leads.length} of ${r.leads.length}; all are in the CSV and JSON exports):`,
      ...leads.map(
        ({ l }, k) =>
          `${k + 1}. ${formatBtc(l.amount, 8)} BTC (${formatShare(l.amount, r.seed_amount)}): ${l.title}; ${l.confidence} confidence, ${describeClaim(l.claim).kind.toLowerCase()}${l.mixed_in ? ", pro-rata share" : ""}${l.address ? `; ${l.address.value}` : ""}${l.first_time !== null ? `; ${formatUtc(l.first_time)}` : ""}`,
      ),
    ].filter(Boolean);
    const scale = Math.max(1, Math.min(2, img.width / 1200));
    const lineH = 22 * scale;
    const width = Math.max(img.width, Math.round(1200 * scale));
    const font = (bold: boolean) => `${bold ? "bold " : ""}${Math.round(15 * scale)}px "Atkinson Hyperlegible Next", sans-serif`;
    // Wrap each line to the image width.
    const measure = document.createElement("canvas").getContext("2d");
    if (!measure) return "The image could not be made in this window.";
    const wrapped: { text: string; bold: boolean }[] = [];
    const partial = new Set(partialNotes(view));
    lines.forEach((t, k) => {
      const bold = k === 0 || partial.has(t);
      measure.font = font(bold);
      let row = "";
      for (const word of t.split(" ")) {
        const next = row ? `${row} ${word}` : word;
        if (row && measure.measureText(next).width > width - 32 * scale) {
          wrapped.push({ text: row, bold });
          row = word;
        } else row = next;
      }
      wrapped.push({ text: row, bold });
    });
    const head = Math.round((wrapped.length + 1) * lineH);
    const canvas = document.createElement("canvas");
    canvas.width = width;
    canvas.height = img.height + head;
    const ctx = canvas.getContext("2d");
    if (!ctx) return "The image could not be made in this window.";
    const css = getComputedStyle(document.documentElement);
    ctx.fillStyle = css.getPropertyValue("--surface").trim() || "#ffffff";
    ctx.fillRect(0, 0, canvas.width, canvas.height);
    ctx.fillStyle = css.getPropertyValue("--ink").trim() || "#000000";
    wrapped.forEach((l, k) => {
      ctx.font = font(l.bold);
      ctx.fillText(l.text, 16 * scale, (k + 1) * lineH);
    });
    ctx.drawImage(img, 0, head);
    const blob = await new Promise<Blob | null>((ok) => canvas.toBlob(ok, "image/png"));
    if (!blob) return "The image could not be made (the graph may be too large); use the CSV or JSON export.";
    return download(`${baseName(view)}.png`, blob, "image/png");
  })();
}
