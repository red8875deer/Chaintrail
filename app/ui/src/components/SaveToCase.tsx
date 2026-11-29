// "Save to case": keeps a trace as it was found (its request, result and what is on screen)
// in a case on this computer, with an optional note.

import { useEffect, useRef, useState } from "react";
import { call } from "../api/client";
import type { AccountTraceRequest, AccountTraceView, CaseSummary, TraceKind, TraceRequest, TraceView } from "../api/types";
import { setCurrentCase, useCurrentCase } from "../lib/cases";
import { formatUtcDate } from "../lib/format";
import { href } from "../lib/route";
import { ErrorBox } from "./bits";
import { caseChanged } from "./CaseNotes";
import { savedViewState } from "./TraceBoard";

/** What a trace page knows about the trace on screen, to save it. */
export interface Saveable {
  kind: TraceKind;
  request: TraceRequest | AccountTraceRequest;
  view: TraceView | AccountTraceView;
}

const NEW = "__new__";

export function SaveToCase({ save }: { save: Saveable }) {
  const current = useCurrentCase();
  const [open, setOpen] = useState(false);
  const [cases, setCases] = useState<CaseSummary[] | null>(null);
  const [choice, setChoice] = useState<string>("");
  const [title, setTitle] = useState("");
  const [note, setNote] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [done, setDone] = useState<{ id: string; title: string; trace: string } | null>(null);
  const panel = useRef<HTMLDivElement>(null);
  // The panel opens under the exports: bring it into view.
  useEffect(() => {
    if (open) panel.current?.scrollIntoView?.({ block: "nearest" });
  }, [open]);

  useEffect(() => {
    if (!open) return;
    setError(null);
    call("case_list", {}).then(
      (l) => {
        setCases(l.cases);
        const known = current && l.cases.some((c) => c.id === current.id);
        setChoice(known ? current!.id : l.cases[0]?.id ?? NEW);
      },
      (e) => {
        setCases([]);
        setChoice(NEW);
        setError(e);
      },
    );
    // Once per opening.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  if (!open)
    return (
      <>
        <button
          type="button"
          className="btn"
          onClick={() => {
            setDone(null);
            setOpen(true);
          }}
        >
          Save to case…
        </button>
        {done && (
          <p className="small saved-note" role="status" style={{ flexBasis: "100%" }}>
            Saved in case <a href={href({ page: "case", id: done.id })}>{done.title}</a>.{" "}
            <a href={href({ page: "ctrace", id: done.id, trace: done.trace })}>Open the saved trace</a>
          </p>
        )}
      </>
    );

  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      let id = choice;
      let caseTitle = cases?.find((c) => c.id === choice)?.title ?? "";
      if (choice === NEW) {
        const c = await call("case_create", { title: title.trim() || `Investigation ${formatUtcDate(Date.now() / 1000)}` });
        id = c.id;
        caseTitle = c.title;
      }
      const file = await call("case_add_trace", {
        id,
        kind: save.kind,
        request: save.request,
        view: save.view,
        view_state: savedViewState(),
        note: note.trim() || null,
      });
      caseChanged(file);
      // Saved traces are appended.
      const added = file.traces[file.traces.length - 1]!;
      setCurrentCase({ id, title: caseTitle });
      setDone({ id, title: caseTitle, trace: added.id });
      setOpen(false);
      setNote("");
      setTitle("");
    } catch (e) {
      setError(e);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="save-to-case" role="group" aria-label="Save to case" ref={panel}>
      <p className="small muted">
        The case keeps this trace as it is now (with its settings, the chain height and the label data used), so it
        can be reopened, checked and run again later. It is kept on this computer only.
      </p>
      <label className="field">
        <span>Case</span>
        <select value={choice} onChange={(e) => setChoice(e.target.value)} disabled={cases === null}>
          {cases?.map((c) => (
            <option key={c.id} value={c.id}>
              {c.title} ({c.traces} trace{c.traces === 1 ? "" : "s"})
            </option>
          ))}
          <option value={NEW}>New case…</option>
        </select>
      </label>
      {choice === NEW && (
        <label className="field">
          <span>Name of the new case</span>
          <input value={title} onChange={(e) => setTitle(e.target.value)} placeholder={`Investigation ${formatUtcDate(Date.now() / 1000)}`} maxLength={200} />
        </label>
      )}
      <label className="field">
        <span>Note on this trace (optional)</span>
        <textarea rows={2} value={note} onChange={(e) => setNote(e.target.value)} />
      </label>
      <div className="actions">
        <button type="button" className="btn primary" disabled={busy || cases === null} onClick={() => void submit()}>
          {busy ? "Saving…" : "Save"}
        </button>
        <button type="button" className="btn subtle" onClick={() => setOpen(false)}>
          Cancel
        </button>
      </div>
      <ErrorBox error={error} />
    </div>
  );
}
