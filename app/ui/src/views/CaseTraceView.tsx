// A trace saved in a case, shown exactly as it was found: the same graph, leads and details
// as a live trace, with what it was made with (time, chain height, label data) and a way to
// run it again with current data. The saved result never changes.

import { useMemo, useState } from "react";
import { call } from "../api/client";
import type { AccountTraceView, CaseTraceView as Saved, TraceData, TraceView } from "../api/types";
import { ErrorBox, Loading, useLoad } from "../components/bits";
import { CaseProvider, NoteEditor, caseChanged } from "../components/CaseNotes";
import { TraceBoard, type ViewState, savedViewState } from "../components/TraceBoard";
import { CHAIN_NAMES } from "../lib/assets";
import { rerunRoute, shortDigest } from "../lib/cases";
import { formatInt, formatUtc } from "../lib/format";
import { toTrace } from "../lib/model";
import { href } from "../lib/route";

/** A saved screen state, if it has the shape the board keeps. */
function asViewState(v: unknown): ViewState | null {
  if (!v || typeof v !== "object") return null;
  const s = v as Partial<ViewState>;
  if (typeof s.hideBp !== "number" || typeof s.simplify !== "boolean" || !Array.isArray(s.expanded)) return null;
  return {
    lead: typeof s.lead === "number" ? s.lead : null,
    hideBp: s.hideBp,
    simplify: s.simplify,
    expanded: s.expanded.filter((x): x is string => typeof x === "string"),
  };
}

/** What the trace was made with, in words. */
export function recordText(view: TraceView | AccountTraceView): string {
  const d: TraceData | null | undefined = view.data;
  const when = view.generated_at ? `on ${formatUtc(view.generated_at)}` : "at a time that was not recorded";
  if (!d) return `Found ${when}, by a version of ChainTrail that did not yet record the chain height and label data`;
  return [
    `Found ${when} with ChainTrail ${d.app_version}, from ${d.source}${d.cached ? " (through the local cache)" : ""}`,
    ...(d.as_of_height !== null && d.as_of_height !== undefined
      ? [
          `traced as the chain stood at block ${formatInt(d.as_of_height)}: later transactions were ignored (address activity, contract checks and labels were those current when it ran)`,
        ]
      : []),
    d.tip_height !== null
      ? `the ${CHAIN_NAMES[d.chain]} chain tip was block ${formatInt(d.tip_height)} when it finished, so nothing later is in it`
      : "the chain tip was not known when it finished",
    `label data ${shortDigest(d.labels.digest)} (${formatInt(d.labels.packs.length)} packs, ${formatInt(d.labels.labelled_addresses)} labelled addresses)`,
  ].join("; ");
}

export function CaseTraceView({ id, trace: traceId }: { id: string; trace: string }) {
  const saved = useLoad(() => call("case_trace", { id, trace: traceId }), [id, traceId]);
  return (
    <CaseProvider id={id}>
      {saved.loading ? (
        <Loading what="Opening the saved trace…" />
      ) : saved.data ? (
        <SavedTrace saved={saved.data} />
      ) : (
        <div className="page">
          <div className="page-inner">
            <ErrorBox error={saved.error} />
            <p>
              <a href={href({ page: "case", id })}>Back to the case</a>
            </p>
          </div>
        </div>
      )}
    </CaseProvider>
  );
}

function SavedTrace({ saved }: { saved: Saved }) {
  const trace = useMemo(() => toTrace(saved.view), [saved.view]);
  const restore = useMemo(() => asViewState(saved.view_state), [saved.view_state]);
  const [entry, setEntry] = useState(saved.entry);
  const [kept, setKept] = useState("");
  const rerun = rerunRoute(entry, saved.request);
  // The chain as it stood when the trace was made: its recorded tip (or the block it was
  // already traced as of).
  const tip = saved.view.data?.as_of_height ?? saved.view.data?.tip_height ?? null;
  const rerunAsOf = tip !== null ? rerunRoute(entry, saved.request, tip) : null;
  const keepView = async () => {
    setKept("Saving…");
    try {
      caseChanged(await call("case_update_trace", { id: saved.case_id, trace: entry.id, view_state: savedViewState() }));
      setKept("This view is kept with the trace.");
    } catch (e) {
      setKept(`Not saved: ${e instanceof Error ? e.message : String(e)}`);
    }
  };
  return (
    <div className="workspace">
      <div className="trace-form saved-trace-bar" role="region" aria-label="Saved trace">
        <div style={{ display: "grid", gap: 4, flex: "1 1 420px" }}>
          <span className="small">
            <a href={href({ page: "case", id: saved.case_id })}>Case: {saved.case_title}</a>
          </span>
          <strong>{entry.title}</strong>
        </div>
        {rerun && (
          <a className="btn primary" href={href(rerun)} title="A new trace with today's data and the same settings">
            Run again with current data
          </a>
        )}
        {rerunAsOf && tip !== null && (
          <a
            className="btn"
            href={href(rerunAsOf)}
            title="A new trace with the same settings that ignores every transaction after the block the saved trace recorded"
          >
            Run again as of block {formatInt(tip)}
          </a>
        )}
        <button type="button" className="btn subtle" onClick={() => void keepView()} title="Keep the selected lead, hidden flows and open groups with the trace">
          Keep this view
        </button>
        {kept && (
          <span className="small" role="status">
            {kept}
          </span>
        )}
        <p className="continuation saved-record" role="note">
          <strong>Saved trace, not updated.</strong> {recordText(saved.view)}. Saved into the case {formatUtc(entry.saved_at)}.
          Funds may have moved and labels may have changed since: run it again to see today's picture (the saved one stays
          as it is).
        </p>
      </div>
      <TraceBoard
        trace={trace}
        running={false}
        error={null}
        restore={restore}
        canvasEmpty={null}
        canvasRunning={null}
        report={{
          heading: `Saved trace ${entry.id}: ${entry.title}`,
          caseTitle: saved.case_title,
          savedAt: entry.saved_at,
          traceNote: entry.note,
        }}
        header={
          <NoteEditor
            label="Note on this trace"
            value={entry.note}
            rows={3}
            onSave={async (text, previous) => {
              const next = await call("case_update_trace", { id: saved.case_id, trace: entry.id, note: text, previous_note: previous });
              caseChanged(next);
              const e = next.traces.find((t) => t.id === entry.id);
              if (e) setEntry(e);
            }}
          />
        }
      />
    </div>
  );
}
