// The PDF report's content (ADR-0014): one trace, or a whole case, as a list of blocks that
// `pdf.ts` lays out on pages. Kept apart from the layout so what the report says can be
// checked in tests.
//
// What it says comes from the same model and wording as the screen and the CSV (`model.ts`,
// `meaning.ts`, `export.ts`): every lead states the basis of its identification (on-chain
// fact, inferred, label) and of its amount (on-chain or an allocation), never more. The
// investigator's own notes are set apart and marked as theirs.

import type { Annotation, CaseFile, CaseTraceView } from "../api/types";
import { CHAIN_NAMES } from "./assets";
import { amountBasis, exactAmount, partialNotes, settingsText } from "./export";
import { formatInt, formatShare, formatUnits, formatUtc } from "./format";
import type { AnyTrace } from "./graph";
import { CONFIDENCE_MEANING, CONFIDENCE_NAMES, categoryName, describeClaim, leadKindName } from "./meaning";
import { type MLead, type Trace, RULE_HELP, RULE_NAMES, assetKey, certainPart, isAllocated, toTrace } from "./model";

export type TextStyle = "normal" | "bold" | "small" | "warn";

export type Block =
  | { kind: "title"; text: string }
  | { kind: "heading"; level: 1 | 2 | 3; text: string }
  | { kind: "text"; text: string; style?: TextStyle }
  | { kind: "fields"; rows: { label: string; value: string; mono?: boolean }[] }
  | { kind: "list"; items: string[]; mono?: boolean }
  | {
      kind: "table";
      columns: { title: string; width: number; mono?: boolean; right?: boolean }[];
      rows: string[][];
    }
  /** The investigator's own words: boxed, and labelled as theirs. */
  | { kind: "note"; title: string; text: string }
  | { kind: "pagebreak" };

export interface ReportDoc {
  /** The document title (also the PDF's title). */
  title: string;
  /** One line under every page: what this is and that leads are not proof. */
  footer: string;
  generatedAt: Date;
  appVersion: string | null;
  blocks: Block[];
}

/** The label on every note in the investigator's own words. */
export const INVESTIGATOR_NOTE = "Investigator's note: the investigator's own words, not from the blockchain or a label source";

/** Shown at the start of every report. */
export const READING_GUIDE = [
  "Leads are leads, not proof. Each lead states how it is known: an on-chain fact (read from the blockchain), inferred (by a named heuristic, with its confidence and evidence) or a label (from a named third-party source). An inference or a label is never presented as a fact.",
  "Each amount states its basis too: on-chain where the traced funds were never mixed with other funds, otherwise an allocation under the trace's rule (a share, not an on-chain fact).",
  "Notes marked as the investigator's own are their words; they are not data and never changed the trace.",
];

const DIRECTION_TEXT = {
  forward: "Forward: where did the funds go?",
  backward: "Backward: where did the funds come from?",
} as const;

function byEquivDesc(a: MLead, b: MLead): number {
  return b.equiv > a.equiv ? 1 : b.equiv < a.equiv ? -1 : 0;
}

/** Every address and transaction a trace shows (to find the notes about them). */
function itemsOf(t: Trace): Set<string> {
  const items = new Set<string>();
  const add = (x: string | null | undefined) => x && items.add(x);
  for (const l of t.leads) {
    add(l.address);
    add(l.txid);
    l.path.forEach(add);
  }
  for (const f of t.flows) {
    add(f.from);
    add(f.to);
    add(f.txid);
  }
  for (const s of t.labelsSeen) add(s.address);
  return items;
}

/** The case's notes on addresses and transactions that this trace shows. */
export function notesFor(t: Trace, annotations: Annotation[]): Annotation[] {
  const items = itemsOf(t);
  return annotations.filter((a) => a.chain === t.chain && items.has(a.item));
}

function noteTitle(a: Annotation): string {
  return `${INVESTIGATOR_NOTE}. On ${a.target === "address" ? "address" : "transaction"} ${a.item} (written ${formatUtc(a.updated_at)})`;
}

export interface TraceContext {
  /** Heading of the trace's section (default: direction and seed). */
  heading?: string;
  /** The case it is saved in, and the investigator's notes on the case. */
  caseTitle?: string;
  caseNotes?: string;
  /** When it was saved into the case, and the investigator's note on it. */
  savedAt?: number;
  traceNote?: string;
  /** The case's notes on addresses and transactions (those this trace shows are included). */
  annotations?: Annotation[];
  /** In a whole-case report the case's notes come once, at the start and the end. */
  inCase?: boolean;
}

/** One trace: what was traced, what it was made with, the accounting, every lead and its
 * path, and the investigator's notes. */
export function traceBlocks(view: AnyTrace, ctx: TraceContext = {}): Block[] {
  const t = toTrace(view);
  const account = t.chain !== "bitcoin";
  const out: Block[] = [];
  const amount = (a: bigint, asset = t.seedAsset) => exactAmount(t, a, asset);
  out.push({
    kind: "heading",
    level: 1,
    text: ctx.heading ?? `${t.direction === "forward" ? "Forward" : "Backward"} trace${account ? ` on ${CHAIN_NAMES[t.chain]}` : ""} from ${t.seed}`,
  });
  for (const n of partialNotes(t)) out.push({ kind: "text", text: n, style: "warn" });

  // What was traced.
  out.push({ kind: "heading", level: 2, text: "What was traced" });
  out.push({
    kind: "fields",
    rows: [
      ...(ctx.caseTitle && !ctx.inCase ? [{ label: "Case", value: ctx.caseTitle }] : []),
      { label: "Direction", value: DIRECTION_TEXT[t.direction] },
      { label: "Chain", value: CHAIN_NAMES[t.chain] },
      { label: "Start", value: t.seed, mono: true },
      {
        label: "Traced amount",
        value: `${amount(t.seedAmount)}${t.seedAsset.contract ? ` (token contract ${t.seedAsset.contract})` : ""}`,
      },
      {
        label: "Allocation",
        value: account
          ? `${RULE_NAMES[t.rule]}: ${RULE_HELP[t.rule]}`
          : "pro-rata: where traced funds were mixed with other funds, each output carries the traced share of the inputs",
      },
      { label: "Settings", value: settingsText(t) },
    ],
  });

  // The record: what it was made with.
  out.push({ kind: "heading", level: 2, text: "Record: what this trace was made with" });
  const d = t.source.view.data;
  const at = t.source.view.generated_at;
  if (!d) {
    out.push({
      kind: "text",
      text: `Traced ${at ? formatUtc(at) : "at a time that was not recorded"}, by a version of ChainTrail that did not yet record the data source, the chain height or the label data used.`,
    });
  } else {
    out.push({
      kind: "fields",
      rows: [
        { label: "Traced", value: at ? formatUtc(at) : "not recorded" },
        ...(ctx.savedAt ? [{ label: "Saved into the case", value: formatUtc(ctx.savedAt) }] : []),
        { label: "ChainTrail", value: `version ${d.app_version}` },
        { label: "Data source", value: `${d.source}${d.cached ? " (through the local cache)" : ""}` },
        {
          label: "Chain tip",
          value:
            d.tip_height !== null
              ? `block ${formatInt(d.tip_height)} when the trace finished: nothing it read is in a later block${d.cached ? " (spend status served from the local cache can be up to its lifetime older)" : ""}`
              : "not known when the trace finished",
        },
        ...(d.as_of_height !== null && d.as_of_height !== undefined
          ? [
              {
                label: "As of",
                value: `block ${formatInt(d.as_of_height)}: transactions in later blocks were ignored; address activity counts, contract checks and labels were those current when the trace ran`,
              },
            ]
          : []),
        { label: "Label data", value: `${formatInt(d.labels.packs.length)} packs, ${formatInt(d.labels.labelled_addresses)} labelled addresses` },
        { label: "Label data SHA3-256", value: d.labels.digest, mono: true },
      ],
    });
    if (d.labels.packs.length > 0) {
      out.push({
        kind: "text",
        style: "small",
        text: "Each pack's SHA3-256 is of its file (check it with: openssl dgst -sha3-256 <file>; built-in packs are in data/labels of the ChainTrail source). The label data digest is over every pack's id and digest.",
      });
      out.push({
        kind: "table",
        columns: [
          { title: "Pack", width: 0.3 },
          { title: "Labels", width: 0.09, right: true },
          { title: "As of", width: 0.12 },
          { title: "File", width: 0.17 },
          { title: "SHA3-256", width: 0.32, mono: true },
        ],
        rows: d.labels.packs.map((p) => [
          `${p.title} (${p.id}; ${p.origin})`,
          formatInt(p.labels),
          p.as_of ?? "",
          p.file ?? "",
          p.digest,
        ]),
      });
    }
  }

  // Accounting: leads + fees + small branches = the traced amount.
  out.push({ kind: "heading", level: 2, text: "Accounting" });
  const leadsTotal = t.leads.reduce((a, l) => a + l.equiv, 0n);
  const total = leadsTotal + t.fees + t.belowThreshold - t.overAllocated;
  out.push({
    kind: "fields",
    rows: [
      { label: `Leads (${formatInt(t.leads.length)})`, value: `${amount(leadsTotal)} (${formatShare(leadsTotal, t.seedAmount)})` },
      { label: "Fees", value: amount(t.fees) },
      { label: "Small branches", value: `${amount(t.belowThreshold)} in branches under ${amount(t.minAmount)}, not followed` },
      ...(t.overAllocated > 0n
        ? [{ label: "Counted twice", value: `-${amount(t.overAllocated)} (replay corrections: a branch already followed got slightly less on a later replay)` }]
        : []),
      {
        label: "Total",
        value:
          total === t.seedAmount
            ? `${amount(total)}, the traced amount`
            : t.rule === "poison"
              ? `${amount(total)}: more than the traced amount ${amount(t.seedAmount)}, as the Poison rule counts every payment made while traced funds are held (upper bounds)`
              : `${amount(total)} (the traced amount is ${amount(t.seedAmount)})`,
      },
    ],
  });

  // Every lead, largest first.
  const leads = [...t.leads].sort(byEquivDesc);
  out.push({ kind: "heading", level: 2, text: `Leads (${formatInt(leads.length)}, largest first)` });
  if (leads.length === 0) out.push({ kind: "text", text: "No leads." });
  else {
    const amountText = (l: MLead) =>
      account && assetKey(l.asset) !== assetKey(t.seedAsset)
        ? `${amount(l.amount, l.asset)} (= ${amount(l.equiv)} of the traced amount)`
        : amount(l.amount, l.asset);
    out.push({
      kind: "table",
      columns: [
        { title: "#", width: 0.05, right: true },
        { title: "Lead", width: 0.33 },
        { title: "Amount", width: 0.22 },
        { title: "Share", width: 0.09, right: true },
        { title: "Confidence", width: 0.11 },
        { title: "Basis", width: 0.2 },
      ],
      rows: leads.map((l, i) => [
        String(i + 1),
        `${l.title}\n${leadKindName(l.kind, t.chain)}${l.category ? `, ${categoryName(l.category)}` : ""}${l.address ? `\n${l.address}` : ""}`,
        amountText(l),
        formatShare(l.equiv, t.seedAmount),
        CONFIDENCE_NAMES[l.confidence],
        `${describeClaim(l.claim).kind}; amount ${isAllocated(t, l) ? "allocated" : "on-chain"}`,
      ]),
    });
    out.push({ kind: "heading", level: 2, text: "Lead details and paths" });
    const notes = ctx.annotations ?? [];
    leads.forEach((l, i) => {
      out.push({ kind: "heading", level: 3, text: `${i + 1}. ${l.title}` });
      const c = describeClaim(l.claim);
      const part = account ? certainPart(l) : null;
      out.push({
        kind: "fields",
        rows: [
          { label: "Kind", value: `${leadKindName(l.kind, t.chain)}${l.category ? `, ${categoryName(l.category)}` : ""}` },
          ...(l.address ? [{ label: "Address", value: l.address, mono: true }] : []),
          { label: "Amount", value: amountText(l) },
          { label: "Share", value: `${formatShare(l.equiv, t.seedAmount)} of the traced amount` },
          { label: "Amount basis", value: amountBasis(t, l) },
          ...(part !== null && isAllocated(t, l)
            ? [{ label: "At least", value: `${amount(part, l.asset)} of it whatever the allocation rule` }]
            : []),
          { label: "Confidence", value: `${CONFIDENCE_NAMES[l.confidence]}: ${CONFIDENCE_MEANING[l.confidence]}` },
          { label: "How it is known", value: `${c.kind}. ${c.headline}` },
          ...(c.evidence.length > 0 ? [{ label: "Evidence", value: c.evidence.map((e) => `- ${e}`).join("\n") }] : []),
          ...(c.url ? [{ label: "Source", value: `${c.url}${c.asOf ? ` (as of ${c.asOf})` : ""}` }] : []),
          ...(l.first_time !== null ? [{ label: "First seen", value: formatUtc(l.first_time) }] : []),
          { label: "Hops", value: String(l.hops) },
          ...(l.txid ? [{ label: "Transaction", value: l.vout !== null && l.vout !== undefined ? `${l.txid}:${l.vout}` : l.txid, mono: true }] : []),
          ...(l.mixed_in ? [{ label: "Mixed in", value: l.mixed_in, mono: true }] : []),
          {
            label: "Path",
            value: l.path.length > 0 ? l.path.map((x, k) => `${k + 1}. ${x}`).join("\n") : "(the start itself)",
            mono: true,
          },
        ],
      });
      for (const a of notes.filter((a) => a.chain === t.chain && a.target === "address" && a.item === l.address))
        out.push({ kind: "note", title: noteTitle(a), text: a.note });
    });
  }

  // Labels the trace met on the way.
  if (t.labelsSeen.length > 0) {
    out.push({ kind: "heading", level: 2, text: "Labels seen on the way" });
    out.push({
      kind: "text",
      style: "small",
      text: "Statements by third-party sources about who an address belongs to. A label is a lead, not proof of ownership.",
    });
    out.push({
      kind: "table",
      columns: [
        { title: "Entity", width: 0.24 },
        { title: "Category", width: 0.14 },
        { title: "Address", width: 0.37, mono: true },
        { title: "Basis", width: 0.25 },
      ],
      rows: t.labelsSeen.map((s) => [
        s.entity || "(not named)",
        categoryName(s.category),
        s.address,
        s.claim.kind === "attribution"
          ? `Label from ${s.claim.source}, ${CONFIDENCE_NAMES[s.claim.confidence].toLowerCase()} confidence${s.claim.as_of ? `, as of ${s.claim.as_of}` : ""}`
          : `${describeClaim(s.claim).kind}`,
      ]),
    });
  }

  // The investigator's notes.
  const traceNotes: Block[] = [];
  if (ctx.caseNotes?.trim() && !ctx.inCase) traceNotes.push({ kind: "note", title: `${INVESTIGATOR_NOTE}. On the case`, text: ctx.caseNotes });
  if (ctx.traceNote?.trim()) traceNotes.push({ kind: "note", title: `${INVESTIGATOR_NOTE}. On this trace`, text: ctx.traceNote });
  for (const a of notesFor(t, ctx.annotations ?? [])) traceNotes.push({ kind: "note", title: noteTitle(a), text: a.note });
  if (traceNotes.length > 0) {
    out.push({ kind: "heading", level: 2, text: "Notes" });
    out.push(...traceNotes);
  }
  return out;
}

function footerText(title: string, generatedAt: Date): string {
  return `ChainTrail · ${title} · made ${formatUtc(generatedAt.getTime() / 1000)} · Leads are leads, not proof: inferences and labels are marked as such`;
}

/** A report on one trace (live, or saved in a case with its notes). */
export function traceReport(view: AnyTrace, ctx: TraceContext = {}, generatedAt = new Date()): ReportDoc {
  const t = toTrace(view);
  const title = "Trace report";
  return {
    title,
    footer: footerText(title, generatedAt),
    generatedAt,
    appVersion: t.source.view.data?.app_version ?? null,
    blocks: [
      { kind: "title", text: `ChainTrail trace report` },
      { kind: "text", style: "small", text: `Made ${formatUtc(generatedAt.getTime() / 1000)}.` },
      ...READING_GUIDE.map((text): Block => ({ kind: "text", text, style: "small" })),
      ...traceBlocks(t, ctx),
    ],
  };
}

/** A report on a whole case: its notes, every saved trace as it was found, and the notes on
 * addresses and transactions. */
export function caseReport(file: CaseFile, traces: CaseTraceView[], generatedAt = new Date()): ReportDoc {
  const title = `Case report: ${file.title}`;
  const blocks: Block[] = [
    { kind: "title", text: title },
    {
      kind: "fields",
      rows: [
        { label: "Case", value: file.id, mono: true },
        { label: "Started", value: formatUtc(file.created_at) },
        { label: "Last changed", value: formatUtc(file.updated_at) },
        { label: "Report made", value: formatUtc(generatedAt.getTime() / 1000) },
        { label: "Saved traces", value: formatInt(file.traces.length) },
        { label: "Notes on addresses and transactions", value: formatInt(file.annotations.length) },
      ],
    },
    ...READING_GUIDE.map((text): Block => ({ kind: "text", text, style: "small" })),
    {
      kind: "text",
      style: "small",
      text: "Every trace is shown as it was found when it was saved, with what it was made with (data source, chain tip, label data). Funds may have moved and labels may have changed since.",
    },
  ];
  if (file.notes.trim()) blocks.push({ kind: "heading", level: 2, text: "Case notes" }, { kind: "note", title: `${INVESTIGATOR_NOTE}. On the case`, text: file.notes });
  blocks.push({ kind: "heading", level: 2, text: "Saved traces" });
  if (file.traces.length === 0) blocks.push({ kind: "text", text: "This case has no saved traces." });
  else
    blocks.push({
      kind: "table",
      columns: [
        { title: "Trace", width: 0.07 },
        { title: "Title", width: 0.3 },
        { title: "Traced", width: 0.17 },
        { title: "Amount", width: 0.2 },
        { title: "Leads", width: 0.08, right: true },
        { title: "Chain tip", width: 0.18 },
      ],
      rows: file.traces.map((e) => [
        e.id,
        `${e.title}${e.partial ? "\n(partial results)" : ""}`,
        `${e.direction}, ${CHAIN_NAMES[e.chain]}\n${formatUtc(e.generated_at)}`,
        `${formatUnits(e.seed_amount, e.decimals, e.chain === "bitcoin" ? 8 : 2)} ${e.symbol}`,
        formatInt(e.leads),
        e.tip_height !== null ? `block ${formatInt(e.tip_height)}` : "not recorded",
      ]),
    });
  for (const e of file.traces) {
    const saved = traces.find((x) => x.entry.id === e.id);
    blocks.push({ kind: "pagebreak" });
    if (!saved) {
      blocks.push(
        { kind: "heading", level: 1, text: `Trace ${e.id}: ${e.title}` },
        { kind: "text", style: "warn", text: "This saved trace could not be read, so it is not in this report." },
      );
      continue;
    }
    blocks.push(
      ...traceBlocks(saved.view, {
        heading: `Trace ${e.id}: ${e.title}`,
        savedAt: e.saved_at,
        traceNote: e.note,
        annotations: file.annotations,
        inCase: true,
      }),
    );
  }
  if (file.annotations.length > 0) {
    blocks.push({ kind: "pagebreak" }, { kind: "heading", level: 1, text: "Notes on addresses and transactions" });
    for (const a of file.annotations)
      blocks.push({ kind: "note", title: `${noteTitle(a)} (${CHAIN_NAMES[a.chain]})`, text: a.note });
  }
  return { title, footer: footerText(title, generatedAt), generatedAt, appVersion: null, blocks };
}
