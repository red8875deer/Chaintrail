// The trace workspace: form, graph, leads and details.

import { type FormEvent, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { TraceProgress, TraceRequest, TraceView as View } from "../api/types";
import { startTrace } from "../api/client";
import { Btc, ErrorBox } from "../components/bits";
import { TraceBoard, type ViewState, savedViewState } from "../components/TraceBoard";
import { ChainSwitch } from "../components/account";
import { partialNotes } from "../lib/export";
import { toTrace } from "../lib/model";
import { extractId, formatBtc, formatElapsed, formatInt, looksLikeAccountAddress, looksLikeAddress, parseBtc, shortSeed } from "../lib/format";
import {
  DEFAULT_MAX_HOPS,
  DEFAULT_MAX_TXS,
  type TraceParams,
  href,
  paramsForSeed,
  parseRoute,
  sameTrace,
} from "../lib/route";

/** Traces opened in this window, newest last: Back and Forward reopen them at once. */
const recent = new Map<string, View>();
const RECENT_MAX = 6;

function plural(n: number, one: string, many = `${one}s`): string {
  return `${n} ${n === 1 ? one : many}`;
}

interface FormState {
  txid: string;
  vout: string;
  to: string;
  direction: "forward" | "backward";
  maxHops: string;
  maxTxs: string;
  minBtc: string;
  checkAddresses: boolean;
  /** Continuing an earlier trace: its share of the seed (sats) and earlier mixing. */
  share?: number;
  mixed?: string;
  /** The earlier traces' seeds, first to latest (" > " between), for the record. */
  from?: string;
  /** Trace as the chain stood at this block (a saved trace re-run at its recorded tip). */
  asOf?: number;
  /** Limits came with a link (an example, a shared trace): a new transaction id starts
   * from the defaults again instead of quietly keeping them. */
  linkLimits?: boolean;
}

/** Limits that differ from the defaults, in words ("max hops 3"). */
function customLimits(f: FormState): string[] {
  const out: string[] = [];
  if (f.maxHops.trim() && f.maxHops.trim() !== String(DEFAULT_MAX_HOPS)) out.push(`max hops ${f.maxHops.trim()}`);
  if (f.maxTxs.trim() && f.maxTxs.trim() !== String(DEFAULT_MAX_TXS)) out.push(`max transactions ${f.maxTxs.trim()}`);
  if (f.minBtc.trim()) out.push(`branches under ${f.minBtc.trim()} BTC ignored`);
  if (!f.checkAddresses) out.push("address checks off");
  return out;
}

const DEFAULT_LIMITS = {
  maxHops: String(DEFAULT_MAX_HOPS),
  maxTxs: String(DEFAULT_MAX_TXS),
  minBtc: "",
  checkAddresses: true,
};

function fromParams(p: TraceParams | null): FormState {
  return {
    txid: p?.txid ?? "",
    vout: p?.vout !== undefined ? String(p.vout) : "",
    to: p?.to ?? "",
    direction: p?.direction ?? "forward",
    maxHops: String(p?.maxHops ?? DEFAULT_MAX_HOPS),
    maxTxs: String(p?.maxTxs ?? DEFAULT_MAX_TXS),
    minBtc: p?.minBtc ?? "",
    checkAddresses: p?.checkAddresses ?? true,
    share: p?.share,
    mixed: p?.mixed,
    from: p?.from,
    asOf: p?.asOf,
    linkLimits:
      p !== null &&
      ((p.maxHops ?? DEFAULT_MAX_HOPS) !== DEFAULT_MAX_HOPS ||
        (p.maxTxs ?? DEFAULT_MAX_TXS) !== DEFAULT_MAX_TXS ||
        !!p.minBtc ||
        p.checkAddresses === false),
  };
}

function toRequest(f: FormState): TraceRequest | string {
  // Explorer links are accepted: the transaction id is taken from them.
  const txid = extractId(f.txid);
  if (/^0[xX][0-9a-fA-F]{64}$/.test(txid)) return "That is an Ethereum transaction hash: choose Ethereum above.";
  if (looksLikeAccountAddress(txid) || looksLikeAccountAddress(f.to))
    return "That is an Ethereum or Tron address: choose the chain above, then trace one of its transactions.";
  if (!/^[0-9a-fA-F]{64}$/.test(txid))
    return looksLikeAddress(txid)
      ? "That is an address, not a transaction id. Look it up with the search at the top to see its transactions, then trace one of them (or put the address in “or paid to address”)."
      : "Enter a transaction id: 64 characters, 0–9 and a–f.";
  if (f.vout.trim() && f.to.trim()) return "Fill in either the output number or the recipient address, not both.";
  if (f.vout.trim() && !/^\d+$/.test(f.vout.trim())) return "The output number must be a whole number (0, 1, 2…).";
  if (f.vout.trim() && Number(f.vout.trim()) > 4_294_967_295) return "That output number is too large.";
  const min = f.minBtc.trim() ? parseBtc(f.minBtc) : null;
  if (f.minBtc.trim() && min === null) return "The minimum must be an amount in BTC, e.g. 0.01 (or 0,01).";
  if (min !== null && min > 21_000_000n * 100_000_000n) return "The minimum is larger than all bitcoin in existence.";
  // Limits are checked, never changed silently.
  const limit = (s: string, name: string, max: number, d: number): number | string => {
    if (!s.trim()) return d;
    if (!/^\d+$/.test(s.trim())) return `${name} must be a whole number.`;
    const n = Number(s.trim());
    return n < 1 || n > max ? `${name} must be between 1 and ${max}.` : n;
  };
  const hops = limit(f.maxHops, "Max hops", 100, DEFAULT_MAX_HOPS);
  if (typeof hops === "string") return hops;
  const txs = limit(f.maxTxs, "Max transactions", 5000, DEFAULT_MAX_TXS);
  if (typeof txs === "string") return txs;
  return {
    txid,
    vout: f.vout.trim() ? Number(f.vout.trim()) : null,
    to: f.to.trim() || null,
    direction: f.direction,
    max_hops: hops,
    max_txs: txs,
    min_sats: min !== null ? Number(min) : null,
    check_addresses: f.checkAddresses,
    share_sats: f.share ?? null,
    mixed_in: f.mixed ?? null,
    continued_from: f.from ?? null,
    as_of_height: f.asOf ?? null,
  };
}

export function TraceView({ params }: { params: TraceParams | null }) {
  const [form, setForm] = useState<FormState>(() => fromParams(params));
  const [view, setView] = useState<View | null>(null);
  /** The request that made the trace on screen (to save it into a case). */
  const [shownRequest, setShownRequest] = useState<TraceRequest | null>(null);
  const [error, setError] = useState<unknown>(null);
  /** A problem with what was typed: shown under the form, the results stay as they were. */
  const [formError, setFormError] = useState("");
  const [running, setRunning] = useState(false);
  const [progress, setProgress] = useState<TraceProgress | null>(null);
  /** The budget of the trace running now, for the progress line. */
  const [runningTxs, setRunningTxs] = useState(DEFAULT_MAX_TXS);
  const [started, setStarted] = useState(0);
  const [now, setNow] = useState(0);
  /** What was on screen for the trace being shown, when it is reopened (Back, reload). */
  const [restore, setRestore] = useState<ViewState | null>(null);
  /** Said to screen readers when a trace finishes or fails. */
  const [announce, setAnnounce] = useState("");
  const runId = useRef(0);

  /** `fresh`: asked for with the Trace button, so never answered from this window's memory. */
  const run = useCallback(async (f: FormState, fresh = false) => {
    const req = toRequest(f);
    if (typeof req === "string") {
      setFormError(req);
      return;
    }
    setFormError("");
    // Every trace gets its own history entry and a link that reproduces it: Back and
    // Forward re-open earlier traces (instantly, from the local cache), and reloading or
    // sharing the link shows the same results.
    const target: TraceParams = {
      txid: req.txid,
      vout: req.vout ?? undefined,
      to: req.to ?? undefined,
      direction: req.direction,
      maxHops: req.max_hops ?? undefined,
      maxTxs: req.max_txs ?? undefined,
      minBtc: f.minBtc.trim() || undefined,
      checkAddresses: req.check_addresses ?? undefined,
      share: f.share,
      mixed: f.mixed,
      from: f.from,
      asOf: f.asOf,
      run: true,
    };
    const current = parseRoute(window.location.hash);
    const url = href({ page: "trace", params: target });
    // Reopening the same trace (Back, Forward, reload) keeps what was on screen.
    let restore: ViewState | null = null;
    if (current.page === "trace" && current.params && sameTrace(current.params, target)) {
      restore = savedViewState();
      history.replaceState(history.state, "", url);
    } else {
      history.pushState(null, "", url);
    }
    const id = ++runId.current;
    setRunning(true);
    setError(null);
    // Old results never stay on screen under a new request (it may fail).
    setView(null);
    setProgress(null);
    setStarted(Date.now());
    setRunningTxs(req.max_txs ?? DEFAULT_MAX_TXS);
    // A trace still running from before is stopped: its result would be thrown away.
    stopRef.current?.();
    stopRef.current = null;
    try {
      const key = JSON.stringify(req);
      let v = !fresh ? recent.get(key) : undefined;
      if (!v) {
        const t = startTrace("btc_trace", req, (p) => id === runId.current && setProgress(p));
        stopRef.current = t.stop;
        v = await t.result;
        if (stopRef.current === t.stop) stopRef.current = null;
      }
      if (id !== runId.current) return;
      const stopped = v.report.leads.some((l) => l.kind.kind === "unexplored" && l.kind.stop.reason === "stopped");
      recent.delete(key);
      // A partial trace (stopped, or branches lost to data errors) is shown but not kept for
      // reopening: Back or reload traces it again.
      if (partialNotes(v).length === 0) recent.set(key, v);
      if (recent.size > RECENT_MAX) recent.delete(recent.keys().next().value!);
      setRestore(restore);
      setView(v);
      setShownRequest(req);
      const ends = v.report.leads.filter((l) => l.kind.kind === "endpoint").length;
      setAnnounce(
        `Trace ${stopped ? "stopped" : "finished"}: ${v.report.leads.length} leads, ${ends} endpoint${ends === 1 ? "" : "s"}. Results are in the panel after the graph.`,
      );
    } catch (e) {
      if (id === runId.current) {
        setError(e);
        setAnnounce("The trace failed; the reason is shown under the form.");
      }
    } finally {
      if (id === runId.current) setRunning(false);
    }
  }, []);
  /** Stops the trace that is running, if any. */
  const stopRef = useRef<(() => void) | null>(null);
  // Leaving the page (or closing it) stops a running trace instead of leaving it to run on.
  useEffect(() => {
    const leave = () => stopRef.current?.();
    window.addEventListener("pagehide", leave);
    return () => {
      window.removeEventListener("pagehide", leave);
      leave();
    };
  }, []);

  // Start immediately when opened from a "Trace…" link.
  useEffect(() => {
    const f = fromParams(params);
    setForm(f);
    if (params?.run) {
      void run(f);
    } else if (!params) {
      // A fresh trace page: drop the previous result and stop any trace still running.
      runId.current += 1;
      stopRef.current?.();
      stopRef.current = null;
      setRunning(false);
      setView(null);
      setError(null);
    }
  }, [params, run]);

  useEffect(() => {
    if (!running) return;
    const t = setInterval(() => setNow(Date.now()), 500);
    return () => clearInterval(t);
  }, [running]);

  const submit = (e: FormEvent) => {
    e.preventDefault();
    void run(form, true);
  };
  // Changing what is traced ends a continuation: its share belongs to that seed only. A new
  // transaction id also drops limits that came with a link (an example's 3 hops).
  const set = <K extends keyof FormState>(k: K, v: FormState[K]) => {
    setFormError("");
    setForm((f) => {
      const seedChanged = k === "txid" || k === "vout" || k === "to" || k === "direction";
      const limit = k === "maxHops" || k === "maxTxs" || k === "minBtc" || k === "checkAddresses";
      const reset = k === "txid" && f.linkLimits && extractId(String(v)) !== extractId(f.txid);
      return {
        ...f,
        ...(reset ? { ...DEFAULT_LIMITS, linkLimits: false } : {}),
        [k]: v,
        ...(seedChanged ? { share: undefined, mixed: undefined, from: undefined, asOf: undefined } : {}),
        ...(limit ? { linkLimits: false } : {}),
      };
    });
  };
  const custom = customLimits(form);
  const trace = useMemo(() => (view ? toTrace(view) : null), [view]);
  const trail = form.from ? form.from.split(" > ") : [];
  const firstTrace = trail.length > 1 ? paramsForSeed(trail[0]!, form.direction) : null;
  const elapsed = (now - started) / 1000;
  const pace =
    progress && elapsed >= 5 && progress.txs_examined >= 5 ? progress.txs_examined / elapsed : null;
  const left = pace && progress ? Math.max(0, runningTxs - progress.txs_examined) / pace : null;
  // Many small branches were not followed: trace again with a tenth of the minimum.
  const lowerMinimum = () => {
    if (!view) return;
    const min = Math.max(1, Math.floor(view.report.min_amount / 10));
    const current = parseRoute(window.location.hash);
    void run({ ...fromParams(current.page === "trace" ? current.params : null), minBtc: formatBtc(min, 8) });
  };

  return (
    <div className="workspace">
      <button
        type="button"
        className="skip-link"
        onClick={() => document.querySelector<HTMLElement>(".side-scroll")?.focus()}
      >
        Skip to results
      </button>
      <p className="sr-only" role="status" aria-live="polite">
        {announce}
      </p>
      <form className="trace-form" onSubmit={submit} aria-label="Trace settings">
        <ChainSwitch chain="bitcoin" />
        <label className="field">
          <span>Transaction id</span>
          <input
            name="txid"
            value={form.txid}
            onChange={(e) => set("txid", e.target.value)}
            placeholder="64-character transaction id"
            spellCheck={false}
            autoComplete="off"
          />
        </label>
        <label className="field">
          <span>Output #</span>
          <input className="narrow" value={form.vout} onChange={(e) => set("vout", e.target.value)} inputMode="numeric" placeholder="all" />
        </label>
        <label className="field">
          <span>or paid to address</span>
          <input
            value={form.to}
            onChange={(e) => set("to", e.target.value)}
            placeholder="optional"
            spellCheck={false}
            style={{ width: "22ch", fontFamily: "var(--mono)", fontSize: "0.85rem" }}
          />
        </label>
        <div className="field">
          <span>Direction</span>
          <div className="segmented" role="group" aria-label="Direction">
            <button type="button" aria-pressed={form.direction === "forward"} onClick={() => set("direction", "forward")}>
              Where did it go?
            </button>
            <button type="button" aria-pressed={form.direction === "backward"} onClick={() => set("direction", "backward")}>
              Where did it come from?
            </button>
          </div>
        </div>
        <button type="submit" className="btn primary" disabled={running}>
          {running ? "Tracing…" : "Trace"}
        </button>
        {custom.length > 0 && (
          <p className="custom-limits small" role="note">
            Not the default limits: {custom.join(", ")}.{" "}
            <button
              type="button"
              className="btn subtle"
              disabled={running}
              onClick={() => setForm((f) => ({ ...f, ...DEFAULT_LIMITS, linkLimits: false }))}
            >
              Use the defaults
            </button>
          </p>
        )}
        {form.asOf !== undefined && (
          <p className="continuation" role="note">
            <strong>As of block {formatInt(form.asOf)}:</strong> spends in later blocks are ignored, so funds are shown where
            they were then. Address activity (busy-wallet checks) and labels are today's.{" "}
            <button type="button" className="btn subtle" disabled={running} onClick={() => void run({ ...form, asOf: undefined })}>
              Trace on today's chain instead
            </button>
          </p>
        )}
        {form.share !== undefined && (
          <p className="continuation" role="note">
            Continuing{" "}
            {trail.length > 0 ? (
              <>
                the trace from <span className="mono">{shortSeed(trail[trail.length - 1]!)}</span>
                {trail.length > 1 && (
                  <>
                    {" "}
                    (step {trail.length} of a trail that started at{" "}
                    {firstTrace ? (
                      <a className="mono" href={href({ page: "trace", params: firstTrace })}>
                        {shortSeed(trail[0]!)}
                      </a>
                    ) : (
                      <span className="mono">{shortSeed(trail[0]!)}</span>
                    )}
                    )
                  </>
                )}
              </>
            ) : (
              "an earlier trace"
            )}
            : following only <Btc sats={form.share} /> of this output, the share that came from it
            {form.mixed ? " (already mixed with other funds, so amounts are pro-rata shares)" : ""}.{" "}
            <button
              type="button"
              className="btn subtle"
              disabled={running}
              onClick={() => void run({ ...form, share: undefined, mixed: undefined })}
            >
              Trace the whole output instead
            </button>
          </p>
        )}
        <details>
          <summary>Limits and options</summary>
          <div className="more">
            <label className="field">
              <span>Max hops</span>
              <input className="narrow" value={form.maxHops} onChange={(e) => set("maxHops", e.target.value)} inputMode="numeric" />
            </label>
            <label className="field">
              <span>Max transactions to fetch</span>
              <input className="narrow" value={form.maxTxs} onChange={(e) => set("maxTxs", e.target.value)} inputMode="numeric" />
            </label>
            <label className="field">
              <span>Ignore branches under (BTC)</span>
              <input value={form.minBtc} onChange={(e) => set("minBtc", e.target.value)} placeholder="0.1% of the amount" style={{ width: "16ch" }} />
            </label>
            <label className="check">
              <input type="checkbox" checked={form.checkAddresses} onChange={(e) => set("checkAddresses", e.target.checked)} />
              <span>
                Check address activity
                <br />
                <span className="muted small">Detects busy exchange and service wallets. Slower on first run.</span>
              </span>
            </label>
          </div>
        </details>
        {formError && (
          <p className="form-error" role="alert">
            {formError}
          </p>
        )}
      </form>

      <TraceBoard
        trace={trace}
        save={view && shownRequest ? { kind: "bitcoin", request: shownRequest, view } : null}
        running={running}
        error={error}
        restore={restore}
        onLowerMinimum={running ? undefined : lowerMinimum}
        canvasEmpty={
          <div className="canvas-empty">
            <div>
              <h2>Follow a payment</h2>
              <p>
                Enter a transaction id above. To follow one payment, add the output number or the address it paid.
                ChainTrail follows the money until it reaches an exchange, a mixer or another service, or until the
                limits you set.
              </p>
              <ErrorBox error={error} />
            </div>
          </div>
        }
        canvasRunning={
          <div className="canvas-empty">
            <div className="progress" role="status" aria-live="polite">
              <div className="track" />
              <strong>Following the funds… {formatElapsed(now - started)}</strong>
              <span className="muted small">
                {progress
                  ? `${plural(progress.txs_examined, "transaction")} examined (budget ${formatInt(runningTxs)}; peel-chain steps are extra), ${plural(progress.pending, "branch", "branches")} queued, ${plural(progress.leads, "lead")} so far`
                  : "Starting… Transactions are kept on this computer once fetched, so repeat traces are much faster."}
              </span>
              {pace !== null && (
                <span className="muted small">
                  {pace.toFixed(1)} transactions a second
                  {left !== null && left > 0
                    ? `; at most about ${formatElapsed(left * 1000)} left at this pace (it often ends sooner)`
                    : ""}
                  .
                </span>
              )}
              <button type="button" className="btn" onClick={() => stopRef.current?.()} disabled={!stopRef.current}>
                Stop and show what was found
              </button>
            </div>
          </div>
        }
      />
    </div>
  );
}
