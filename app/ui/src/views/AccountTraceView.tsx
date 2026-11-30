// The trace workspace for Ethereum and Tron: a form for what one transaction paid one
// address in one asset, the allocation rule and the limits; the results are the same board
// as for Bitcoin (components/TraceBoard), fed through the trace model.

import { type FormEvent, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { call, startTrace } from "../api/client";
import type {
  AccountChain,
  AccountTraceRequest,
  AccountTraceView as View,
  AccountTxView,
  AllocationRule,
  TraceProgress,
} from "../api/types";
import { ChainSwitch } from "../components/account";
import { Amount, ErrorBox } from "../components/bits";
import { TraceBoard, type ViewState, savedViewState } from "../components/TraceBoard";
import { CHAIN_NAMES, knownDecimals, NATIVE, sameAsset } from "../lib/assets";
import { partialNotes } from "../lib/export";
import {
  extractId,
  formatElapsed,
  formatInt,
  formatUnits,
  isAccountTxHash,
  shortId,
  shortSeed,
} from "../lib/format";
import { DEFAULT_LIMITS, type FormState, customLimits, fromParams, toAccountRequest } from "../lib/accountForm";
import { RULE_HELP, RULE_NAMES, toTrace, traceTokens } from "../lib/model";
import {
  type AccountTraceParams,
  DEFAULT_MAX_ADDRESSES,
  href,
  paramsForAccountSeed,
  parseRoute,
  sameAccountTrace,
} from "../lib/route";

/** Traces opened in this window, newest last: Back and Forward reopen them at once. */
const recent = new Map<string, View>();
const RECENT_MAX = 6;

const RULES: AllocationRule[] = ["pro_rata", "fifo", "lifo", "libr", "poison"];

function plural(n: number, one: string, many = `${one}s`): string {
  return `${n} ${n === 1 ? one : many}`;
}

export function AccountTraceView({ chain, params }: { chain: AccountChain; params: AccountTraceParams | null }) {
  const [form, setForm] = useState<FormState>(() => fromParams(params));
  const [view, setView] = useState<View | null>(null);
  /** The request that made the trace on screen (to save it into a case). */
  const [shownRequest, setShownRequest] = useState<AccountTraceRequest | null>(null);
  const [error, setError] = useState<unknown>(null);
  /** A problem with what was typed: shown under the form, the results stay as they were. */
  const [formError, setFormError] = useState("");
  const [running, setRunning] = useState(false);
  const [progress, setProgress] = useState<TraceProgress | null>(null);
  const [runningBudget, setRunningBudget] = useState(DEFAULT_MAX_ADDRESSES);
  const [started, setStarted] = useState(0);
  const [now, setNow] = useState(0);
  const [restore, setRestore] = useState<ViewState | null>(null);
  const [announce, setAnnounce] = useState("");
  /** The transaction in the hash field, to pick a transfer from (and know its decimals). */
  const [tx, setTx] = useState<AccountTxView | null>(null);
  const runId = useRef(0);
  const stopRef = useRef<(() => void) | null>(null);
  const txRef = useRef<AccountTxView | null>(null);
  txRef.current = tx;

  // Load the transaction typed in, so its transfers can be picked.
  const typedHash = extractId(form.hash);
  useEffect(() => {
    setTx(null);
    if (!isAccountTxHash(typedHash)) return;
    let live = true;
    const t = setTimeout(() => {
      call("account_tx", { chain, hash: typedHash })
        .then((v) => live && setTx(v))
        .catch(() => {});
    }, 350);
    return () => {
      live = false;
      clearTimeout(t);
    };
  }, [chain, typedHash]);

  /** Decimals of the traced asset: native, a known token, or from the loaded transaction. */
  const decimalsFor = useCallback(
    (f: FormState, t: AccountTxView | null): number | null => {
      const token = f.token.trim() || null;
      const known = knownDecimals(chain, token);
      if (known !== null) return known;
      const tr = t?.transfers.find((x) => sameAsset(x.asset, { contract: chain === "ethereum" ? token?.toLowerCase() ?? null : token }));
      return tr?.asset.decimals ?? null;
    },
    [chain],
  );

  const run = useCallback(
    async (f: FormState, fresh = false) => {
      let decimals = decimalsFor(f, txRef.current);
      if (decimals === null && f.min.trim()) {
        // A link with a minimum for an unknown token: the transaction says its decimals.
        const t = await call("account_tx", { chain, hash: extractId(f.hash) }).catch(() => null);
        decimals = decimalsFor(f, t);
      }
      const req = toAccountRequest(chain, f, decimals);
      if (typeof req === "string") {
        setFormError(req);
        return;
      }
      setFormError("");
      const target: AccountTraceParams = {
        chain,
        hash: req.hash,
        to: req.to,
        token: req.token ?? undefined,
        direction: req.direction,
        rule: req.rule ?? undefined,
        maxHops: req.max_hops ?? undefined,
        maxAddresses: req.max_addresses ?? undefined,
        maxHistory: req.max_history ?? undefined,
        min: f.min.trim() || undefined,
        checkAddresses: req.check_addresses ?? undefined,
        share: f.share,
        mixed: f.mixed,
        from: f.from,
        asOf: f.asOf,
        run: true,
      };
      const current = parseRoute(window.location.hash);
      const url = href({ page: "atrace", chain, params: target });
      let restoreState: ViewState | null = null;
      if (current.page === "atrace" && current.params && sameAccountTrace(current.params, target)) {
        restoreState = savedViewState();
        history.replaceState(history.state, "", url);
      } else {
        history.pushState(null, "", url);
      }
      const id = ++runId.current;
      setRunning(true);
      setError(null);
      setView(null);
      setProgress(null);
      setStarted(Date.now());
      setRunningBudget(req.max_addresses ?? DEFAULT_MAX_ADDRESSES);
      stopRef.current?.();
      stopRef.current = null;
      try {
        const key = JSON.stringify(req);
        let v = !fresh ? recent.get(key) : undefined;
        if (!v) {
          const t = startTrace("account_trace", req, (p) => id === runId.current && setProgress(p));
          stopRef.current = t.stop;
          v = await t.result;
          if (stopRef.current === t.stop) stopRef.current = null;
        }
        if (id !== runId.current) return;
        const stopped = v.report.leads.some((l) => l.kind.kind === "unexplored" && l.kind.stop.reason === "stopped");
        recent.delete(key);
        if (partialNotes(v).length === 0) recent.set(key, v);
        if (recent.size > RECENT_MAX) recent.delete(recent.keys().next().value!);
        setRestore(restoreState);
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
    },
    [chain, decimalsFor],
  );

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
  // Changing what is traced ends a continuation: its share belongs to that seed only.
  const set = <K extends keyof FormState>(k: K, v: FormState[K]) => {
    setFormError("");
    setForm((f) => {
      const seedChanged = k === "hash" || k === "to" || k === "token" || k === "direction";
      const limit = k === "maxHops" || k === "maxAddresses" || k === "maxHistory" || k === "min" || k === "checkAddresses";
      const reset = k === "hash" && f.linkLimits && extractId(String(v)) !== extractId(f.hash);
      return {
        ...f,
        ...(reset ? { ...DEFAULT_LIMITS, linkLimits: false } : {}),
        [k]: v,
        ...(seedChanged ? { share: undefined, mixed: undefined, from: undefined, asOf: undefined } : {}),
        ...(limit ? { linkLimits: false } : {}),
      };
    });
  };

  const trace = useMemo(() => (view ? toTrace(view) : null), [view]);
  // The transfers of the typed transaction that can be traced (not to itself).
  const picks = (tx?.transfers ?? []).filter((t) => t.from !== t.to);
  const pickKey = (to: string, token: string | null) => `${chain === "ethereum" ? to.toLowerCase() : to}|${(token ?? "").toLowerCase()}`;
  const chosen = pickKey(form.to.trim(), form.token.trim() || null);
  const decimals = decimalsFor(form, tx);
  const symbol =
    (form.token.trim()
      ? tx?.transfers.find((t) => pickKey(t.to, t.asset.contract) === chosen)?.asset.symbol
      : NATIVE[chain].symbol) ?? "units of the token";
  const custom = customLimits(form, symbol);
  const trail = form.from ? form.from.split(" > ") : [];
  const tokens = trace ? traceTokens(trace) : [];
  const firstTrace = trail.length > 1 ? paramsForAccountSeed(trail[0]!, chain, form.direction, tokens) : null;
  const elapsed = (now - started) / 1000;
  const pace = progress && elapsed >= 5 && progress.txs_examined >= 3 ? progress.txs_examined / elapsed : null;
  const left = pace && progress ? Math.max(0, runningBudget - progress.txs_examined) / pace : null;

  // Many small branches were not followed: trace again with a tenth of the minimum.
  const lowerMinimum = () => {
    if (!view) return;
    const r = view.report;
    const m = BigInt(r.min_amount) / 10n;
    const min = formatUnits(m > 0n ? m : 1n, r.seed_asset.decimals, 0);
    const current = parseRoute(window.location.hash);
    void run({ ...fromParams(current.page === "atrace" ? current.params : null), min });
  };

  return (
    <div className="workspace">
      <button type="button" className="skip-link" onClick={() => document.querySelector<HTMLElement>(".side-scroll")?.focus()}>
        Skip to results
      </button>
      <p className="sr-only" role="status" aria-live="polite">
        {announce}
      </p>
      <form className="trace-form" onSubmit={submit} aria-label="Trace settings">
        <ChainSwitch chain={chain} />
        <label className="field">
          <span>Transaction hash</span>
          <input
            name="hash"
            value={form.hash}
            onChange={(e) => set("hash", e.target.value)}
            placeholder={chain === "ethereum" ? "0x… (66 characters)" : "64-character transaction hash"}
            spellCheck={false}
            autoComplete="off"
          />
        </label>
        {picks.length > 0 && (
          <label className="field">
            <span>Transfer</span>
            <select
              className="transfer-pick"
              value={picks.some((t) => pickKey(t.to, t.asset.contract) === chosen) ? chosen : ""}
              onChange={(e) => {
                const t = picks.find((x) => pickKey(x.to, x.asset.contract) === e.target.value);
                if (!t) return;
                setFormError("");
                setForm((f) => ({ ...f, to: t.to, token: t.asset.contract ?? "", share: undefined, mixed: undefined, from: undefined, asOf: undefined }));
              }}
            >
              <option value="" disabled>
                Choose what this transaction paid…
              </option>
              {[...new Map(picks.map((t) => [pickKey(t.to, t.asset.contract), t])).values()].map((t) => (
                <option key={pickKey(t.to, t.asset.contract)} value={pickKey(t.to, t.asset.contract)}>
                  {formatUnits(t.amount, t.asset.decimals)} {t.asset.symbol} → {shortId(t.to, 8, 6)}
                  {t.to_label ? ` (${t.to_label.entity})` : ""}
                </option>
              ))}
            </select>
          </label>
        )}
        <label className="field">
          <span>Paid to address</span>
          <input
            value={form.to}
            onChange={(e) => set("to", e.target.value)}
            placeholder="recipient"
            spellCheck={false}
            autoComplete="off"
            style={{ width: "22ch", fontFamily: "var(--mono)", fontSize: "0.85rem" }}
          />
        </label>
        <label className="field">
          <span>Token contract</span>
          <input
            value={form.token}
            onChange={(e) => set("token", e.target.value)}
            placeholder={`empty: ${NATIVE[chain].symbol}`}
            spellCheck={false}
            autoComplete="off"
            style={{ width: "18ch", fontFamily: "var(--mono)", fontSize: "0.85rem" }}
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
        <label className="field">
          <span>Allocation</span>
          <select value={form.rule} onChange={(e) => set("rule", e.target.value as AllocationRule)} aria-describedby="rule-help">
            {RULES.map((r) => (
              <option key={r} value={r}>
                {RULE_NAMES[r]}
                {r === "pro_rata" ? " (default)" : r === "poison" ? " (upper bound)" : ""}
              </option>
            ))}
          </select>
        </label>
        <button type="submit" className="btn primary" disabled={running}>
          {running ? "Tracing…" : "Trace"}
        </button>
        <p id="rule-help" className={form.rule === "poison" ? "upper-bound rule-help" : "rule-help"}>
          <strong>{RULE_NAMES[form.rule]}:</strong> {RULE_HELP[form.rule]} The rule only matters where traced funds meet other
          funds in one address; amounts moved by an address that held only traced funds are on-chain facts under every rule.
        </p>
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
            <strong>As of block {formatInt(form.asOf)}:</strong> movements in later blocks are ignored, so funds are shown
            where they were then. Address activity, contract checks and labels are today's.{" "}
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
                      <a className="mono" href={href({ page: "atrace", chain, params: firstTrace })}>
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
            : following only{" "}
            {decimals !== null ? <Amount units={form.share} asset={{ symbol, decimals }} /> : `${form.share} base units`} of this
            transfer, the share that came from it
            {form.mixed ? ` (already mixed with other funds or swapped, so amounts are allocations under the ${RULE_NAMES[form.rule]} rule)` : ""}.{" "}
            <button type="button" className="btn subtle" disabled={running} onClick={() => void run({ ...form, share: undefined, mixed: undefined })}>
              Trace the whole transfer instead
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
              <span>Max addresses (histories read)</span>
              <input className="narrow" value={form.maxAddresses} onChange={(e) => set("maxAddresses", e.target.value)} inputMode="numeric" />
            </label>
            <label className="field">
              <span>History limit per address</span>
              <input className="narrow" value={form.maxHistory} onChange={(e) => set("maxHistory", e.target.value)} inputMode="numeric" />
            </label>
            <label className="field">
              <span>Ignore branches under ({symbol})</span>
              <input value={form.min} onChange={(e) => set("min", e.target.value)} placeholder="0.1% of the amount" style={{ width: "16ch" }} />
            </label>
            <label className="check">
              <input type="checkbox" checked={form.checkAddresses} onChange={(e) => set("checkAddresses", e.target.checked)} />
              <span>
                Check address activity
                <br />
                <span className="muted small">Detects contracts, busy service wallets and deposit addresses.</span>
              </span>
            </label>
            <p className="small muted" style={{ flexBasis: "100%", margin: 0 }}>
              Following an address reads its whole history of the asset. An address with more movements than the history
              limit is treated as a likely service (busy wallet) and not followed.
            </p>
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
        save={view && shownRequest ? { kind: "account", request: shownRequest, view } : null}
        running={running}
        error={error}
        restore={restore}
        onLowerMinimum={running ? undefined : lowerMinimum}
        canvasEmpty={
          <div className="canvas-empty">
            <div>
              <h2>Follow a payment on {CHAIN_NAMES[chain]}</h2>
              <p>
                Enter a transaction hash and choose the transfer to follow: the address it paid, and the token if it was not{" "}
                {NATIVE[chain].symbol}. ChainTrail replays each address's history in order and follows the money until it
                reaches an exchange, a contract or another service, or until the limits you set. Swaps continue in the asset
                received.
              </p>
              <p className="small muted">
                Easiest: open a transaction from the search at the top and use “Where it went” on one of its transfers.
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
                  ? `${plural(progress.txs_examined, "address history", "address histories")} read (budget ${formatInt(runningBudget)}), ${plural(progress.pending, "branch", "branches")} queued, ${plural(progress.leads, "lead")} so far`
                  : "Starting… An address's whole history of the asset is read, so busy addresses take longer."}
              </span>
              {pace !== null && left !== null && left > 0 && (
                <span className="muted small">
                  At most about {formatElapsed(left * 1000)} left at this pace (it often ends sooner).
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
