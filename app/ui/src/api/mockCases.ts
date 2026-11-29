// Case files in mock mode (`?mock=1`): the service's case commands (crates/ct-service/src/
// cases.rs) on this browser tab's session storage, with the same checks the UI relies on
// (conflicts, missing cases). Demos and browser tests only.

import type {
  AccountTraceView,
  Annotation,
  CaseFile,
  CaseTraceEntry,
  Chain,
  Commands,
  TraceKind,
  TraceView,
} from "./types";
import { CHAIN_NAMES } from "../lib/assets";
import { normalizeItem } from "../lib/cases";
import { shortSeed } from "../lib/format";

interface Saved {
  kind: TraceKind;
  saved_at: number;
  request: unknown;
  view: unknown;
  view_state: unknown;
}

interface Store {
  cases: Record<string, CaseFile>;
  traces: Record<string, Saved>;
}

const KEY = "chaintrail-mock-cases";
let memory: Store | null = null;

function load(): Store {
  if (memory) return memory;
  try {
    memory = JSON.parse(sessionStorage.getItem(KEY) ?? "null") as Store | null;
  } catch {
    memory = null;
  }
  memory ??= { cases: {}, traces: {} };
  return memory;
}

function save(s: Store): void {
  memory = s;
  try {
    sessionStorage.setItem(KEY, JSON.stringify(s));
  } catch {
    /* storage full or unavailable: kept in memory */
  }
}

const now = () => Math.floor(Date.now() / 1000);
const fail = (kind: string, message: string) => {
  throw { kind, message };
};

function get(s: Store, id: string): CaseFile {
  const c = s.cases[id];
  if (!c) fail("not_found", `There is no case ${id} on this computer (it may have been deleted).`);
  return c!;
}

function conflict(what: string): never {
  throw {
    kind: "conflict",
    message: `The ${what} changed in another window since you opened it, so your change was not saved. Reload to see the other change (copy your text first).`,
  };
}

function summarize(id: string, kind: TraceKind, request: unknown, view: unknown): CaseTraceEntry {
  const v = view as TraceView | AccountTraceView;
  const r = v.report;
  const account = "chain" in r;
  const chain: Chain = account ? r.chain : "bitcoin";
  const leads = r.leads as { kind: { kind: string; stop?: { reason: string } } }[];
  const entry: CaseTraceEntry = {
    id,
    kind,
    title: "",
    note: "",
    saved_at: now(),
    chain,
    direction: r.direction,
    seed: r.seed,
    seed_amount: String(r.seed_amount),
    symbol: account ? r.seed_asset.symbol : "BTC",
    decimals: account ? r.seed_asset.decimals : 8,
    leads: leads.length,
    endpoints: leads.filter((l) => l.kind.kind === "endpoint").length,
    partial: leads.some((l) => l.kind.kind === "unexplored" && (l.kind.stop?.reason === "stopped" || l.kind.stop?.reason === "error")),
    generated_at: v.generated_at ?? 0,
    tip_height: v.data?.tip_height ?? null,
    label_digest: v.data?.labels.digest ?? null,
    app_version: v.data?.app_version ?? null,
    continued_from: r.config.continued_from ?? null,
    request: request as CaseTraceEntry["request"],
  };
  entry.title = `${r.direction === "forward" ? "Forward" : "Backward"}${account ? ` on ${CHAIN_NAMES[chain]}` : ""} from ${shortSeed(r.seed)}`;
  return entry;
}

let counter = 0;

export function mockCaseCall(name: keyof Commands, req: unknown): unknown {
  const s = load();
  const q = req as Record<string, unknown>;
  const id = String(q.id ?? "");
  const change = (f: (c: CaseFile) => void): CaseFile => {
    const c = structuredClone(get(s, id));
    f(c);
    c.updated_at = now();
    s.cases[id] = c;
    save(s);
    return c;
  };
  switch (name) {
    case "case_list":
      return {
        cases: Object.values(s.cases)
          .sort((a, b) => b.updated_at - a.updated_at)
          .map((c) => ({
            id: c.id,
            title: c.title,
            created_at: c.created_at,
            updated_at: c.updated_at,
            traces: c.traces.length,
            annotations: c.annotations.length,
          })),
        problems: [],
        folder: "(demo: this browser tab only)",
      };
    case "case_create": {
      const title = String(q.title ?? "").trim();
      if (!title) fail("invalid_input", "Give the case a name.");
      const t = now();
      const c: CaseFile = {
        format: "chaintrail-case",
        version: 1,
        id: `${new Date().toISOString().slice(0, 10)}-${(Date.now() + ++counter).toString(16).slice(-6)}`,
        title,
        notes: String(q.notes ?? ""),
        created_at: t,
        updated_at: t,
        next_trace: 1,
        traces: [],
        annotations: [],
      };
      s.cases[c.id] = c;
      save(s);
      return c;
    }
    case "case_get":
      return get(s, id);
    case "case_update":
      return change((c) => {
        if (typeof q.notes === "string") {
          if (typeof q.previous_notes === "string" && q.previous_notes !== c.notes) conflict("case notes");
          c.notes = q.notes;
        }
        if (typeof q.title === "string" && q.title.trim()) c.title = q.title.trim();
      });
    case "case_delete":
      get(s, id);
      delete s.cases[id];
      for (const k of Object.keys(s.traces)) if (k.startsWith(`${id}/`)) delete s.traces[k];
      save(s);
      return null;
    case "case_add_trace":
      return change((c) => {
        const tid = `t${c.next_trace++}`;
        const e = summarize(tid, q.kind as TraceKind, q.request, q.view);
        if (typeof q.title === "string" && q.title.trim()) e.title = q.title.trim();
        e.note = typeof q.note === "string" ? q.note : "";
        c.traces.push(e);
        s.traces[`${id}/${tid}`] = { kind: e.kind, saved_at: e.saved_at, request: q.request, view: q.view, view_state: q.view_state ?? null };
      });
    case "case_trace": {
      const c = get(s, id);
      const entry = c.traces.find((t) => t.id === q.trace);
      const saved = s.traces[`${id}/${String(q.trace)}`];
      if (!entry || !saved) fail("not_found", `Case ${id} has no saved trace ${String(q.trace)}.`);
      return { case_id: c.id, case_title: c.title, entry, request: saved!.request, view: saved!.view, view_state: saved!.view_state };
    }
    case "case_update_trace":
      return change((c) => {
        const e = c.traces.find((t) => t.id === q.trace);
        if (!e) return fail("not_found", `no saved trace ${String(q.trace)}`);
        if (typeof q.note === "string") {
          if (typeof q.previous_note === "string" && q.previous_note !== e.note) conflict("trace note");
          e.note = q.note;
        }
        if (typeof q.title === "string" && q.title.trim()) e.title = q.title.trim();
        if (q.view_state !== undefined) {
          const saved = s.traces[`${id}/${e.id}`];
          if (saved) saved.view_state = q.view_state;
        }
      });
    case "case_remove_trace":
      return change((c) => {
        c.traces = c.traces.filter((t) => t.id !== q.trace);
        delete s.traces[`${id}/${String(q.trace)}`];
      });
    case "case_annotate":
      return change((c) => {
        const chain = q.chain as Chain;
        const target = q.target as Annotation["target"];
        const item = normalizeItem(chain, target, String(q.item));
        const note = String(q.note ?? "").trimEnd();
        const at = c.annotations.findIndex((a) => a.chain === chain && a.target === target && a.item === item);
        const current = at >= 0 ? c.annotations[at]!.note : "";
        if (typeof q.previous === "string" && q.previous.trimEnd() !== current) conflict("note");
        if (!note.trim()) {
          if (at >= 0) c.annotations.splice(at, 1);
        } else if (at >= 0) c.annotations[at] = { ...c.annotations[at]!, note, updated_at: now() };
        else c.annotations.push({ chain, target, item, note, updated_at: now() });
      });
    case "case_export": {
      const c = get(s, id);
      return {
        format: "chaintrail-case-export",
        version: 1,
        exported_at: now(),
        app_version: "mock",
        case: c,
        traces: c.traces.map((t) => ({ format: "chaintrail-case-trace", version: 1, id: t.id, ...s.traces[`${id}/${t.id}`] })),
      };
    }
    case "case_import": {
      const b = q.bundle as { format?: string; case?: CaseFile; traces?: (Saved & { id: string })[] };
      if (b?.format !== "chaintrail-case-export" || !b.case) fail("invalid_input", "This file is not a ChainTrail case export file");
      const c = mockCaseCall("case_create", { title: b.case!.title, notes: b.case!.notes }) as CaseFile;
      const out = structuredClone(c);
      for (const e of b.case!.traces) {
        const saved = b.traces?.find((t) => t.id === e.id);
        if (!saved) fail("invalid_input", `This case file lacks its trace ${e.id}.`);
        const tid = `t${out.next_trace++}`;
        out.traces.push({ ...e, id: tid });
        s.traces[`${c.id}/${tid}`] = { kind: saved!.kind, saved_at: saved!.saved_at, request: saved!.request, view: saved!.view, view_state: saved!.view_state };
      }
      out.annotations = b.case!.annotations ?? [];
      s.cases[c.id] = out;
      save(s);
      return out;
    }
  }
  return fail("not_found", `unknown command ${String(name)}`);
}
