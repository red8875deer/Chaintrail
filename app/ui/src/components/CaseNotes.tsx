// The investigator's own notes: on a case, on a saved trace, and on addresses and
// transactions in a case. Notes are their words, shown as theirs; never labels, never used by
// the trace engine.

import { createContext, type ReactNode, useCallback, useContext, useEffect, useRef, useState } from "react";
import { ApiError, call } from "../api/client";
import type { AnnotationTarget, CaseFile, Chain } from "../api/types";
import { annotationOf, setCurrentCase } from "../lib/cases";
import { href } from "../lib/route";
import { ErrorBox } from "./bits";

/** The case open on this page, for notes on addresses and transactions. */
export interface CaseCtx {
  file: CaseFile;
  /** After a change: the case as the service now has it. */
  update: (f: CaseFile) => void;
  /** Read the case again (after a change in another window). */
  reload: () => Promise<CaseFile | null>;
}

export const CaseContext = createContext<CaseCtx | null>(null);

/** Every case provider on the page hears of a change made through any of them. */
const FILE_EVENT = "chaintrail-case-file";

/** Tell every open view of this case what the service now has. */
export function caseChanged(f: CaseFile): void {
  window.dispatchEvent(new CustomEvent<CaseFile>(FILE_EVENT, { detail: f }));
}

/**
 * A case as the service has it, kept current: reloaded when the window comes back into focus
 * (another window may have changed it) and when any view on this page changes it.
 */
export function useCaseFile(id: string | null | undefined) {
  const [state, setState] = useState<{ file: CaseFile | null; error: unknown; loading: boolean }>({
    file: null,
    error: null,
    loading: !!id,
  });
  const reload = useCallback(async () => {
    if (!id) return null;
    try {
      const f = await call("case_get", { id });
      setState({ file: f, error: null, loading: false });
      return f;
    } catch (e) {
      // A case that no longer exists is forgotten as the current one.
      if (e instanceof ApiError && e.kind === "not_found") setCurrentCase(null);
      setState({ file: null, error: e, loading: false });
      return null;
    }
  }, [id]);
  useEffect(() => {
    setState({ file: null, error: null, loading: !!id });
    void reload();
    const onFile = (e: Event) => {
      const f = (e as CustomEvent<CaseFile>).detail;
      if (f.id === id) setState({ file: f, error: null, loading: false });
    };
    const onFocus = () => void reload();
    window.addEventListener(FILE_EVENT, onFile);
    window.addEventListener("focus", onFocus);
    return () => {
      window.removeEventListener(FILE_EVENT, onFile);
      window.removeEventListener("focus", onFocus);
    };
  }, [id, reload]);
  const file = state.file && state.file.id === id ? state.file : null;
  return { ...state, file, reload };
}

/** Provides a case to the notes below (nothing while it loads, or if there is none). */
export function CaseProvider({ id, children }: { id: string | null | undefined; children: ReactNode }) {
  const c = useCaseFile(id);
  const ctx = c.file ? { file: c.file, update: caseChanged, reload: c.reload } : null;
  return <CaseContext.Provider value={ctx}>{children}</CaseContext.Provider>;
}

/**
 * A text box for a note, saved with a button (or Ctrl+Enter). It says what text it replaces,
 * so a change made meanwhile in another window is never overwritten unseen.
 */
export function NoteEditor({
  label,
  value,
  onSave,
  onReload,
  onCancel,
  rows = 4,
  placeholder,
  autoFocus,
}: {
  label: string;
  value: string;
  /** Saves `text`, which replaces `previous`. */
  onSave: (text: string, previous: string) => Promise<void>;
  /** The latest saved text, after a conflict. */
  onReload?: () => Promise<string | null>;
  onCancel?: () => void;
  rows?: number;
  placeholder?: string;
  autoFocus?: boolean;
}) {
  const [text, setText] = useState(value);
  /** The saved text this editor started from. */
  const [base, setBase] = useState(value);
  const [status, setStatus] = useState("");
  const [error, setError] = useState<unknown>(null);
  const [conflict, setConflict] = useState(false);
  const [busy, setBusy] = useState(false);
  const textRef = useRef(text);
  textRef.current = text;
  const baseRef = useRef(base);
  baseRef.current = base;
  // A new saved value (the case was reloaded) replaces the text only if it was not edited;
  // edited text keeps the value it started from, so saving it checks for a conflict.
  useEffect(() => {
    if (textRef.current === baseRef.current) {
      setText(value);
      setBase(value);
    }
  }, [value]);
  const dirty = text !== base;
  const save = async () => {
    if (!dirty || busy) return;
    setBusy(true);
    setError(null);
    setStatus("Saving…");
    try {
      await onSave(text, base);
      setBase(text);
      setConflict(false);
      setStatus("Saved.");
    } catch (e) {
      setStatus("");
      setError(e);
      setConflict(e instanceof ApiError && e.kind === "conflict");
    } finally {
      setBusy(false);
    }
  };
  const loadOther = async () => {
    const latest = (await onReload?.()) ?? null;
    if (latest !== null) {
      setText(latest);
      setBase(latest);
    }
    setConflict(false);
    setError(null);
    setStatus("Showing the other window's version.");
  };
  return (
    <div className="note-editor">
      <label className="field">
        <span>{label}</span>
        <textarea
          rows={rows}
          value={text}
          placeholder={placeholder}
          autoFocus={autoFocus}
          onChange={(e) => {
            setText(e.target.value);
            setStatus("");
          }}
          onKeyDown={(e) => {
            if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
              e.preventDefault();
              void save();
            }
          }}
        />
      </label>
      <div className="actions">
        <button type="button" className="btn" disabled={!dirty || busy} onClick={() => void save()}>
          Save note
        </button>
        {onCancel && (
          <button type="button" className="btn subtle" onClick={onCancel}>
            {dirty ? "Cancel" : "Close"}
          </button>
        )}
        <span className="small muted" role="status">
          {status || (dirty ? "Not saved yet (Ctrl+Enter saves)." : "")}
        </span>
      </div>
      <ErrorBox error={error} />
      {conflict && onReload && (
        <p className="small">
          Your text is still in the box.{" "}
          <button type="button" className="btn subtle" onClick={() => void loadOther()}>
            Show the other version instead
          </button>{" "}
          (copy yours first if you want to keep it).
        </p>
      )}
    </div>
  );
}

/** The investigator's note on an address or transaction in the open case. */
export function ItemNote({ chain, target, item }: { chain: Chain; target: AnnotationTarget; item: string }) {
  const ctx = useContext(CaseContext);
  const [editing, setEditing] = useState(false);
  useEffect(() => setEditing(false), [item]);
  if (!ctx) return null;
  const note = annotationOf(ctx.file, chain, target, item)?.note ?? "";
  const what = target === "address" ? "address" : "transaction";
  const caseLink = (
    <a href={href({ page: "case", id: ctx.file.id })} title="Open the case">
      {ctx.file.title}
    </a>
  );
  if (!editing)
    return note ? (
      <div className="own-note">
        <div className="own-note-head">
          <span className="small">
            <strong>Your note</strong> <span className="muted">(case {caseLink})</span>
          </span>
          <button type="button" className="btn subtle" onClick={() => setEditing(true)}>
            Edit
          </button>
        </div>
        <p className="own-note-text">{note}</p>
      </div>
    ) : (
      <p className="small">
        <button type="button" className="btn subtle" onClick={() => setEditing(true)}>
          Add a note on this {what}
        </button>{" "}
        <span className="muted">in case {caseLink}</span>
      </p>
    );
  return (
    <div className="own-note">
      <NoteEditor
        label={`Your note on this ${what} (case “${ctx.file.title}”; yours, not a label)`}
        value={note}
        rows={3}
        autoFocus
        onCancel={() => setEditing(false)}
        onSave={async (text, previous) => {
          ctx.update(await call("case_annotate", { id: ctx.file.id, chain, target, item, note: text, previous }));
          setEditing(false);
        }}
        onReload={async () => {
          const f = await ctx.reload();
          return f ? (annotationOf(f, chain, target, item)?.note ?? "") : null;
        }}
      />
    </div>
  );
}
