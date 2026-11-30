// The results of a trace, for every chain: the graph with its notice and tools, the details
// of what is selected, the leads, the accounting and the exports. The trace pages (Bitcoin and
// Ethereum/Tron) own the form and the running trace; they hand a finished trace here as the
// model (lib/model.ts).

import { type ReactNode, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import { exportCsv, exportJson, exportPng, partialNotes } from "../lib/export";
import { buildDisplay, defaultMinShareBp, displayPath, findNodes, isGroupId, leadPath, leadSpine, nodeForLead, routeToNode } from "../lib/graph";
import { formatInt } from "../lib/format";
import type { Trace } from "../lib/model";
import type { TraceContext } from "../lib/report";
import { ErrorBox } from "./bits";
import { CaseContext } from "./CaseNotes";
import { DetailsPanel } from "./DetailsPanel";
import { type GraphControls, GraphCanvas, type Selection } from "./GraphCanvas";
import { LeadsPanel } from "./LeadsPanel";
import { Legend } from "./Legend";
import { type Saveable, SaveToCase } from "./SaveToCase";

/** What the investigator had on screen for a trace, kept in its history entry. */
export interface ViewState {
  lead: number | null;
  hideBp: number;
  simplify: boolean;
  expanded: string[];
}

export function savedViewState(): ViewState | null {
  return (history.state as { ui?: ViewState } | null)?.ui ?? null;
}

/** Graphs with more addresses than this show "Arranging…" before a redraw. */
const BIG_VIEW = 300;

const keys = new WeakMap<Trace, number>();
let nextKey = 0;
function traceKey(t: Trace): number {
  let k = keys.get(t);
  if (k === undefined) {
    k = ++nextKey;
    keys.set(t, k);
  }
  return k;
}

export function TraceBoard(props: {
  trace: Trace | null;
  running: boolean;
  /** The canvas before any result (the start screen, with any error). */
  canvasEmpty: ReactNode;
  /** The canvas while a trace runs (progress and Stop). */
  canvasRunning: ReactNode;
  error: unknown;
  /** What was on screen for this trace before (Back, Forward, reload). */
  restore: ViewState | null;
  /** Trace again with a lower minimum branch size. */
  onLowerMinimum?: () => void;
  /** The trace on screen as it can be saved into a case (live traces only). */
  save?: Saveable | null;
  /** Shown above the leads (a saved trace's record, say). */
  header?: ReactNode;
  /** For the PDF report: the saved trace's case title, note and when it was saved. */
  report?: TraceContext;
}) {
  const { trace, running } = props;
  // A new trace starts its board afresh (selection, slider, groups), from `restore` if any.
  if (trace && !running) return <Board key={traceKey(trace)} {...props} trace={trace} />;
  return (
    <div className="board">
      <div className="canvas-wrap">
        {!running && props.canvasEmpty}
        {running && props.canvasRunning}
      </div>
      <aside className="side" aria-label="Results">
        <div className="side-scroll" tabIndex={-1}>
          <p className="muted small">Results appear here: where the funds went, how much, and how sure we are.</p>
        </div>
      </aside>
    </div>
  );
}

function Board({
  trace,
  error,
  restore,
  onLowerMinimum,
  save,
  header,
  report,
}: {
  trace: Trace;
  error: unknown;
  restore: ViewState | null;
  onLowerMinimum?: () => void;
  save?: Saveable | null;
  header?: ReactNode;
  report?: TraceContext;
}) {
  // The case open on this page: its notes on addresses and transactions this trace shows go
  // into the PDF report (and, for a saved trace, the case notes).
  const caseCtx = useContext(CaseContext);
  const initial = useMemo(() => {
    if (restore)
      return {
        hideBp: restore.hideBp,
        simplify: restore.simplify,
        expanded: new Set(restore.expanded),
        lead: restore.lead !== null && restore.lead < trace.leads.length ? restore.lead : null,
      };
    // Show the strongest result at once: the largest endpoint, else the largest branch.
    const first = trace.leads.findIndex((l) => l.kind.kind !== "unexplored");
    return {
      hideBp: defaultMinShareBp(trace),
      simplify: true,
      expanded: new Set<string>(),
      lead: first >= 0 ? first : trace.leads.length > 0 ? 0 : null,
    };
    // Once per trace (the board is keyed by it).
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  /** Where the last export went ("Saved to …"). */
  const [saved, setSaved] = useState("");
  /** The details of the selection take the whole side panel (the list is hidden). */
  const [detailsFull, setDetailsFull] = useState(false);
  const [selectedLead, setSelectedLead] = useState<number | null>(initial.lead);
  const [selection, setSelection] = useState<Selection>(null);
  const [hideBp, setHideBp] = useState(initial.hideBp);
  // The slider moves freely; the graph follows once it settles (each change re-lays out).
  const [sliderBp, setSliderBp] = useState(initial.hideBp);
  // Redrawing a big graph blocks the page for a moment: say so first, then do it.
  const [busy, setBusy] = useState(false);
  const bigRef = useRef(false);
  bigRef.current = trace.graph.nodes.length > BIG_VIEW;
  const heavy = useCallback((apply: () => void) => {
    if (!bigRef.current) return apply();
    setBusy(true);
    requestAnimationFrame(() =>
      setTimeout(() => {
        apply();
        setBusy(false);
      }, 0),
    );
  }, []);
  useEffect(() => setSliderBp(hideBp), [hideBp]);
  useEffect(() => {
    if (sliderBp === hideBp) return;
    const t = setTimeout(() => heavy(() => setHideBp(sliderBp)), 250);
    return () => clearTimeout(t);
  }, [sliderBp, hideBp, heavy]);
  const [simplify, setSimplify] = useState(initial.simplify);
  /** The checkbox follows the click at once; the graph follows `simplify`. */
  const [simplifyBox, setSimplifyBox] = useState(initial.simplify);
  useEffect(() => setSimplifyBox(simplify), [simplify]);
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(initial.expanded);
  const [noteClosed, setNoteClosed] = useState(false);
  /** Nodes to bring into view after the graph changes (e.g. an opened group). */
  const [viewTarget, setViewTarget] = useState<{ ids: string[] } | null>(null);
  /** Nodes found with "Find in graph", drawn with their route from the start. */
  const [found, setFound] = useState<{ nodes: ReadonlySet<string>; edges: ReadonlySet<string> }>({
    nodes: new Set(),
    edges: new Set(),
  });
  const [findText, setFindText] = useState("");
  const [findNote, setFindNote] = useState("");
  const findIndex = useRef<{ q: string; i: number }>({ q: "", i: 0 });
  const controls = useRef<GraphControls | null>(null);

  // Keep what is on screen in this trace's history entry, for Back and Forward.
  useEffect(() => {
    const t = setTimeout(() => {
      const ui: ViewState = { lead: selectedLead, hideBp, simplify, expanded: [...expanded] };
      history.replaceState({ ...((history.state as object | null) ?? {}), ui }, "", window.location.href);
    }, 300);
    return () => clearTimeout(t);
  }, [selectedLead, hideBp, simplify, expanded]);

  const partial = partialNotes(trace);
  const exporting = (p: Promise<string> | null) => {
    if (!p) {
      setSaved("There is no graph to save at the current setting.");
      return;
    }
    setSaved("Saving…");
    p.then(setSaved, (e: unknown) => setSaved(`Not saved: ${e instanceof Error ? e.message : String(e)}`));
  };

  // What is drawn: small flows hidden, small branches grouped. The main route to every lead
  // selected so far is revealed and stays revealed, so selecting leads does not reshuffle
  // the graph (it only changes when a route that was hidden has to be drawn).
  const reportPath = useMemo(() => (selectedLead !== null ? leadPath(trace, selectedLead) : null), [trace, selectedLead]);
  const revealedRef = useRef<{ nodes: Set<string>; edges: Set<string> }>({ nodes: new Set(), edges: new Set() });
  const revealed = useMemo(() => {
    let r = revealedRef.current;
    if (selectedLead !== null) {
      const s = leadSpine(trace, selectedLead);
      const missing = [...s.nodes].some((n) => !r.nodes.has(n)) || [...s.edges].some((e) => !r.edges.has(e));
      if (missing) r = { nodes: new Set([...r.nodes, ...s.nodes]), edges: new Set([...r.edges, ...s.edges]) };
    }
    revealedRef.current = r;
    return r;
  }, [trace, selectedLead]);
  const display = useMemo(
    () =>
      buildDisplay(trace, {
        minShareBp: hideBp,
        simplify,
        expanded,
        keep: found.nodes.size ? new Set([...revealed.nodes, ...found.nodes]) : revealed.nodes,
        keepEdges: found.edges.size ? new Set([...revealed.edges, ...found.edges]) : revealed.edges,
      }),
    [trace, hideBp, simplify, expanded, revealed, found],
  );
  const path = useMemo(() => (reportPath ? displayPath(display, reportPath) : null), [display, reportPath]);
  const focusId = useMemo(() => {
    if (selectedLead === null) return null;
    const n = nodeForLead(trace, selectedLead);
    return n ? (display.nodeOf.get(n.id) ?? null) : null;
  }, [trace, display, selectedLead]);
  const expand = (id: string) => {
    const g = display.groups.get(id);
    setExpanded((cur) => new Set([...cur, id]));
    setSelection(null);
    if (g) setViewTarget({ ids: g.members });
  };

  // Find an address or transaction in this trace: draw it with its route and select it.
  // Enter again moves to the next match.
  const find = () => {
    const q = findText.trim();
    const matches = findNodes(trace, q);
    if (matches.length === 0) {
      setFindNote(q.length < 4 ? "Type at least 4 characters." : "Not in this trace.");
      return;
    }
    const i = findIndex.current.q === q ? (findIndex.current.i + 1) % matches.length : 0;
    findIndex.current = { q, i };
    const n = matches[i]!;
    const route = routeToNode(trace, n.id);
    const next = { nodes: new Set([...found.nodes, ...route.nodes]), edges: new Set([...found.edges, ...route.edges]) };
    // Open any group or run of addresses that still stands in for it.
    const open = new Set(expanded);
    for (let k = 0; k < 4; k++) {
      const d = buildDisplay(trace, {
        minShareBp: hideBp,
        simplify,
        expanded: open,
        keep: new Set([...revealed.nodes, ...next.nodes]),
        keepEdges: new Set([...revealed.edges, ...next.edges]),
      });
      const at = d.nodeOf.get(n.id);
      if (!at || !isGroupId(at)) break;
      open.add(at);
    }
    if (open.size !== expanded.size) setExpanded(open);
    setFound(next);
    setSelection({ type: "node", id: n.id });
    setViewTarget({ ids: [n.id] });
    setFindNote(matches.length > 1 ? `${i + 1} of ${matches.length}: Enter for the next` : "");
  };

  // Back to where the trace starts.
  const goToStart = () => {
    const seed = trace.graph.nodes.find((n) => n.seed);
    const id = seed ? (display.nodeOf.get(seed.id) ?? seed.id) : null;
    if (!id) return;
    setSelection({ type: "node", id });
    controls.current?.focus(id);
  };

  // Selecting never toggles off (arrow keys and clicks stay predictable); selecting the
  // chosen lead again brings it back into view. Close or Esc clears it.
  const selectLead = (i: number) => {
    if (i === selectedLead) {
      const n = nodeForLead(trace, i);
      const id = n ? display.nodeOf.get(n.id) : undefined;
      if (id) setViewTarget({ ids: [id] });
    }
    setSelectedLead(i);
    setSelection(null);
  };

  const account = trace.chain !== "bitcoin";
  const linesNote = account
    ? `Amounts on lines are in the asset of the point they leave (lines out of a swap say their asset); line widths use the share of the traced ${trace.seedAsset.symbol} they stand for.`
    : "Amounts on lines are BTC.";

  return (
    <div className="board">
      <div className="canvas-wrap">
        {partial.length > 0 && (
          <div className="partial-banner" role="alert">
            {partial.map((t) => (
              <p key={t}>{t}</p>
            ))}
          </div>
        )}
        {!noteClosed && (display.hidden > 0 || display.unlinked > 0 || display.groups.size > 0) && (
          <div className="view-note" role="status">
            <p>
              Showing {formatInt(display.shown)} of {formatInt(display.total)} {account ? "points" : "addresses"}
              {display.total - display.shown - display.hidden - display.unlinked > 0 &&
                ` (and ${formatInt(display.total - display.shown - display.hidden - display.unlinked)} more inside groups and runs)`}
              {display.hidden > 0 &&
                `; ${formatInt(display.hidden)} with smaller flows ${display.hidden === 1 ? "is" : "are"} hidden (slider below)`}
              {display.unlinked > 0 && `; ${formatInt(display.unlinked)} not linked to the start`}.
              {display.groups.size > 0 && " Groups and runs of addresses open on click."} Every lead is listed with the results.
            </p>
            <button type="button" className="note-close" aria-label="Close this note" onClick={() => setNoteClosed(true)}>
              ×
            </button>
          </div>
        )}
        <div className="canvas-stage">
          <GraphCanvas
            display={display}
            path={path}
            focusId={focusId}
            viewTarget={viewTarget}
            selected={selection}
            onSelect={(s) => {
              setSelection(s);
              if (s?.type === "node" && !isGroupId(s.id)) {
                const n = trace.graph.nodes.find((x) => x.id === s.id);
                // Keep the chosen lead if it ends here too (several can share an address).
                setSelectedLead((cur) => (n?.lead ? (cur !== null && n.lead.others.includes(cur) ? cur : n.lead.index) : null));
              }
            }}
            controls={controls}
            busy={busy}
            onOpen={expand}
          />
          <Legend trace={trace} />
        </div>
        <div className="canvas-tools" role="toolbar" aria-label="Graph tools">
          <label title="Hide flows smaller than this share of the traced amount">
            Hide flows under {(sliderBp / 100).toFixed(sliderBp % 100 ? 1 : 0)}%
            <input
              type="range"
              min={0}
              max={1000}
              step={10}
              value={sliderBp}
              aria-valuetext={`${(sliderBp / 100).toFixed(sliderBp % 100 ? 1 : 0)} percent of the traced amount`}
              onChange={(e) => setSliderBp(Number(e.target.value))}
            />
          </label>
          <label title="Group many small branches and collapse long runs of plain addresses">
            <input
              type="checkbox"
              checked={simplifyBox}
              onChange={(e) => {
                const on = e.target.checked;
                setSimplifyBox(on);
                heavy(() => setSimplify(on));
              }}
            />
            Group small branches
          </label>
          <form
            className="find"
            role="search"
            onSubmit={(e) => {
              e.preventDefault();
              find();
            }}
          >
            <input
              aria-label="Find an address or transaction in this graph"
              placeholder="Find address or tx"
              value={findText}
              onChange={(e) => {
                setFindText(e.target.value);
                setFindNote("");
              }}
              spellCheck={false}
            />
            {findNote && (
              <span className="small muted" role="status">
                {findNote}
              </span>
            )}
          </form>
          <button type="button" className="btn subtle" onClick={goToStart} title="Show where the trace starts">
            Start
          </button>
          <button type="button" className="btn subtle" onClick={() => controls.current?.fit()}>
            Fit
          </button>
          <button
            type="button"
            className="btn subtle"
            title="Undo any nodes you dragged and lay the graph out again"
            onClick={() => controls.current?.relayout()}
          >
            Reset layout
          </button>
        </div>
        {display.elements.length === 0 && (
          <div className="canvas-empty" role="status">
            <p>
              Nothing to draw at this setting: every flow is smaller than the “Hide flows under” share. Move the slider left to
              show them.
            </p>
          </div>
        )}
      </div>

      <aside className={`side${detailsFull ? " details-full" : ""}`} aria-label="Results">
        {/* The selection's details and the list scroll separately: nothing is drawn under
            the details, and the details can take the whole panel. */}
        <div className="side-details">
          <button
            type="button"
            className="linklike small details-size"
            aria-pressed={detailsFull}
            onClick={() => setDetailsFull((f) => !f)}
          >
            {detailsFull ? "Show the list of leads again" : "Details at full height"}
          </button>
          <DetailsPanel
            trace={trace}
            display={display}
            onExpand={expand}
            selection={selection}
            selectedLead={selection ? null : selectedLead}
            onClose={() => {
              setSelection(null);
              setSelectedLead(null);
              setDetailsFull(false);
              // Keep keyboard users in place: back to the graph.
              document.querySelector<HTMLElement>(".canvas")?.focus();
            }}
          />
        </div>
        <div className="side-scroll" tabIndex={-1}>
          {header}
          {error ? <ErrorBox error={error} /> : null}
          {partial.length > 0 && (
            <div className="partial-banner" role="note">
              {partial.map((t) => (
                <p key={t}>{t}</p>
              ))}
            </div>
          )}
          <LeadsPanel
            trace={trace}
            selectedLead={selectedLead}
            onSelectLead={selectLead}
            onGoToStart={goToStart}
            onClearLead={() => {
              setSelectedLead(null);
              setSelection(null);
            }}
            onLowerMinimum={trace.minAmount <= 1n ? undefined : onLowerMinimum}
          />
          <div className="callout">
            Leads are leads, not proof. Anything inferred or taken from a label is marked as such; check it before acting on
            it.
          </div>
          <div className="actions">
            <button type="button" className="btn" onClick={() => exporting(exportJson(trace))}>
              Save report (JSON)
            </button>
            <button type="button" className="btn" onClick={() => exporting(exportCsv(trace))}>
              Save leads (CSV)
            </button>
            <button
              type="button"
              className="btn"
              title="A report to read and file: what was traced, what it was made with, every lead with its basis and path, and your notes"
              onClick={() =>
                exporting(
                  (async () => {
                    const { exportTracePdf } = await import("../lib/pdfExport");
                    return exportTracePdf(trace, {
                      ...report,
                      caseNotes: report?.caseTitle ? caseCtx?.file.notes : undefined,
                      annotations: caseCtx?.file.annotations ?? [],
                    });
                  })(),
                )
              }
            >
              Save report (PDF)
            </button>
            <button
              type="button"
              className="btn"
              onClick={() => {
                const png = controls.current?.png() ?? "";
                const note = `Drawn: ${display.shown} of ${display.total} ${account ? "points (addresses, one per asset, and swaps)" : "addresses"}${display.hidden > 0 ? `; ${display.hidden} with flows under ${(hideBp / 100).toFixed(hideBp % 100 ? 1 : 0)}% of the traced amount hidden` : ""}${display.groups.size > 0 ? "; smaller branches grouped and runs of addresses collapsed" : ""}. ${linesNote} Every lead is in the CSV and JSON exports.`;
                exporting(exportPng(trace, png, note));
              }}
            >
              Save graph (PNG)
            </button>
            {save && <SaveToCase save={save} />}
          </div>
          {saved && (
            <p className="small saved-note" role="status">
              {saved}
            </p>
          )}
        </div>
      </aside>
    </div>
  );
}
