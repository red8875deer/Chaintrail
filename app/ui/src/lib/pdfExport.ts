// Saving PDF reports (ADR-0014). Loaded only when a report is made: it brings pdf-lib and the
// fonts (bundled into this chunk, so the desktop app needs no file access to read them).

import { call } from "../api/client";
import type { CaseFile, CaseTraceView } from "../api/types";
import { download } from "./export";
import type { AnyTrace } from "./graph";
import { toTrace } from "./model";
import { fontFiles } from "./fonts";
import { renderPdf } from "./pdf";
import { type TraceContext, caseReport, traceReport } from "./report";

function fileName(parts: string[]): string {
  return `${parts
    .join("-")
    .replace(/[^0-9A-Za-z._-]+/g, "-")
    .replace(/-+/g, "-")
    .replace(/^-|-$/g, "")
    .slice(0, 120)}.pdf`;
}

/** Saves a PDF report on one trace (with its case notes when it is saved in a case). */
export async function exportTracePdf(view: AnyTrace, ctx: TraceContext = {}): Promise<string> {
  const t = toTrace(view);
  const doc = traceReport(t, ctx);
  const pdf = await renderPdf(doc, fontFiles());
  const seed = t.seed.split(/[^0-9a-zA-Z]+/).filter(Boolean);
  const name = fileName([
    "chaintrail-report",
    ...(t.chain === "bitcoin" ? [] : [t.chain]),
    t.direction,
    seed[0]?.slice(0, 16) ?? "trace",
  ]);
  // A copy in a plain ArrayBuffer, as Blob wants it.
  return download(name, new Uint8Array(pdf), "application/pdf");
}

/** Saves a PDF report on a whole case: its notes and every saved trace as it was found. */
export async function exportCasePdf(file: CaseFile): Promise<string> {
  const traces: CaseTraceView[] = [];
  for (const e of file.traces) {
    try {
      traces.push(await call("case_trace", { id: file.id, trace: e.id }));
    } catch {
      // Listed in the report as not readable, never left out silently.
    }
  }
  const pdf = await renderPdf(caseReport(file, traces), fontFiles());
  return download(fileName(["chaintrail-case", file.title, file.id]), new Uint8Array(pdf), "application/pdf");
}
