// Case files (ADR-0013): which case is open, finding notes in it, and running a saved trace
// again. The cases themselves are kept by the service (crates/ct-service/src/cases.rs).

import { useEffect, useState } from "react";
import type {
  AccountTraceRequest,
  Annotation,
  AnnotationTarget,
  CaseFile,
  CaseTraceEntry,
  Chain,
  TraceRequest,
} from "../api/types";
import { plainUnits } from "./format";
import { type Route, isAccountChain } from "./route";

/** The case the investigator is working in: "Save to case" offers it first, and notes on
 * addresses and transactions go into it. Remembered on this computer only. */
export interface CurrentCase {
  id: string;
  title: string;
}

const KEY = "chaintrail-case";
const EVENT = "chaintrail-case-changed";

export function currentCase(): CurrentCase | null {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? "null") as CurrentCase | null;
    return v && typeof v.id === "string" && typeof v.title === "string" ? v : null;
  } catch {
    return null;
  }
}

export function setCurrentCase(c: CurrentCase | null): void {
  try {
    if (c) localStorage.setItem(KEY, JSON.stringify({ id: c.id, title: c.title }));
    else localStorage.removeItem(KEY);
  } catch {
    /* storage unavailable: the case is simply not remembered */
  }
  window.dispatchEvent(new Event(EVENT));
}

/** The current case, kept up to date when it changes here or in another window. */
export function useCurrentCase(): CurrentCase | null {
  const [c, setC] = useState(currentCase);
  useEffect(() => {
    const on = () => setC(currentCase());
    window.addEventListener(EVENT, on);
    window.addEventListener("storage", on);
    return () => {
      window.removeEventListener(EVENT, on);
      window.removeEventListener("storage", on);
    };
  }, []);
  return c;
}

/** The investigator's note on an address or transaction in a case, if any. */
export function annotationOf(
  c: CaseFile | null | undefined,
  chain: Chain,
  target: AnnotationTarget,
  item: string,
): Annotation | undefined {
  if (!c) return undefined;
  const key = normalizeItem(chain, target, item);
  return c.annotations.find((a) => a.chain === chain && a.target === target && a.item === key);
}

/** As the service writes it: lowercase transaction ids and Ethereum addresses. */
export function normalizeItem(chain: Chain, target: AnnotationTarget, item: string): string {
  const t = item.trim();
  if (target === "transaction") {
    const body = t.replace(/^0x/i, "").toLowerCase();
    return chain === "ethereum" ? `0x${body}` : body;
  }
  return chain === "ethereum" ? t.toLowerCase() : t;
}

/** An amount in base units as typed into a form ("0.001", not "0.00100000"). */
function typed(units: string | number, decimals: number): string {
  const s = plainUnits(units, decimals);
  return s.includes(".") ? s.replace(/0+$/, "").replace(/\.$/, "") : s;
}

/**
 * The trace page that runs a saved trace again with the same settings: with today's data, or
 * with `asOf`, as the chain stood at that block (the saved trace's recorded tip: later
 * transactions are ignored). The new result is a new trace: the saved one stays as it was.
 */
export function rerunRoute(
  entry: CaseTraceEntry,
  request: TraceRequest | AccountTraceRequest,
  asOf?: number,
): Route | null {
  if (entry.kind === "bitcoin") {
    const r = request as TraceRequest;
    if (!r.txid) return null;
    return {
      page: "trace",
      params: {
        txid: r.txid,
        vout: r.vout ?? undefined,
        to: r.to ?? undefined,
        direction: r.direction,
        maxHops: r.max_hops ?? undefined,
        maxTxs: r.max_txs ?? undefined,
        minBtc: r.min_sats !== null && r.min_sats !== undefined ? typed(r.min_sats, 8) : undefined,
        checkAddresses: r.check_addresses === false ? false : undefined,
        share: r.share_sats ?? undefined,
        mixed: r.mixed_in ?? undefined,
        from: r.continued_from ?? undefined,
        asOf,
        run: true,
      },
    };
  }
  const r = request as AccountTraceRequest;
  if (!isAccountChain(r.chain) || !r.hash) return null;
  return {
    page: "atrace",
    chain: r.chain,
    params: {
      chain: r.chain,
      hash: r.hash,
      to: r.to,
      token: r.token || undefined,
      direction: r.direction,
      rule: r.rule ?? undefined,
      maxHops: r.max_hops ?? undefined,
      maxAddresses: r.max_addresses ?? undefined,
      maxHistory: r.max_history ?? undefined,
      min: r.min_units ? typed(r.min_units, entry.decimals) : undefined,
      checkAddresses: r.check_addresses === false ? false : undefined,
      share: r.share_units ?? undefined,
      mixed: r.mixed_in ?? undefined,
      from: r.continued_from ?? undefined,
      asOf,
      run: true,
    },
  };
}

/** A digest shortened for reading (the full value is in exports and the case file). */
export function shortDigest(d: string | null | undefined): string {
  return d ? d.slice(0, 12) : "–";
}
