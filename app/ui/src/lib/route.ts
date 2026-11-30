// Hash routes, so links work the same in the desktop app and in the browser:
// #/  #/address/<addr>  #/tx/<txid>  #/trace?txid=…&vout=…&to=…&dir=forward&run=1  #/labels
// Ethereum and Tron links carry the chain:
// #/ethereum/tx/<hash>  #/tron/address/<addr>  #/trace?chain=ethereum&hash=…&to=…&token=…&rule=fifo
// Case files: #/cases  #/case/<id>  #/case/<id>/trace/<trace id>

import { useEffect, useState } from "react";
import type { AccountChain, AllocationRule, Direction } from "../api/types";

export interface TraceParams {
  txid: string;
  vout?: number;
  to?: string;
  direction: Direction;
  maxHops?: number;
  maxTxs?: number;
  minBtc?: string;
  checkAddresses?: boolean;
  /** Continuing an earlier trace: follow only this many sats (the share it traced here). */
  share?: number;
  /** Continuing an earlier trace whose funds were mixed in this transaction. */
  mixed?: string;
  /** Continuing an earlier trace: its seed, for the record. */
  from?: string;
  /** Trace as the chain stood at this block (later spends ignored). */
  asOf?: number;
  /** Start the trace immediately. */
  run?: boolean;
}

/** A trace on Ethereum or Tron: what one transaction paid one address in one asset. */
export interface AccountTraceParams {
  chain: AccountChain;
  hash: string;
  /** The recipient of the traced transfer. */
  to: string;
  /** Token contract; absent for the native coin. */
  token?: string;
  direction: Direction;
  rule?: AllocationRule;
  maxHops?: number;
  /** Most addresses whose history is read. */
  maxAddresses?: number;
  /** Most movements read of one address's history. */
  maxHistory?: number;
  /** Ignore branches under this amount of the traced asset, as typed ("0.5"). */
  min?: string;
  checkAddresses?: boolean;
  /** Continuing an earlier trace: follow only this much (base units, a decimal string). */
  share?: string;
  /** Continuing an earlier trace whose funds were mixed (or swapped) in this transaction. */
  mixed?: string;
  /** Continuing an earlier trace: its seed, for the record. */
  from?: string;
  /** Trace as the chain stood at this block (later movements ignored). */
  asOf?: number;
  run?: boolean;
}

export const ACCOUNT_CHAINS: readonly AccountChain[] = ["ethereum", "tron"];

export function isAccountChain(c: string | null | undefined): c is AccountChain {
  return c === "ethereum" || c === "tron";
}

const RULES: readonly AllocationRule[] = ["pro_rata", "fifo", "lifo", "libr", "poison"];

export type Route =
  | { page: "home" }
  | { page: "address"; address: string }
  | { page: "tx"; txid: string }
  | { page: "trace"; params: TraceParams | null }
  | { page: "atx"; chain: AccountChain; hash: string }
  | { page: "aaddress"; chain: AccountChain; address: string }
  | { page: "atrace"; chain: AccountChain; params: AccountTraceParams | null }
  | { page: "labels"; address?: string }
  | { page: "cases" }
  | { page: "case"; id: string }
  /** A trace saved in a case, shown as it was saved. */
  | { page: "ctrace"; id: string; trace: string };

export function parseRoute(hash: string): Route {
  const h = hash.replace(/^#/, "");
  const [path = "", query = ""] = h.split("?");
  const parts = path.split("/").filter(Boolean).map(decodeURIComponent);
  const q = new URLSearchParams(query);
  const num = (k: string) => {
    const v = q.get(k);
    return v !== null && v !== "" && /^\d+$/.test(v) ? Number(v) : undefined;
  };
  if (isAccountChain(parts[0])) {
    const chain = parts[0];
    if (parts[1] === "tx" && parts[2]) return { page: "atx", chain, hash: parts[2] };
    if (parts[1] === "address" && parts[2]) return { page: "aaddress", chain, address: parts[2] };
    return { page: "home" };
  }
  if (parts[0] === "trace" && isAccountChain(q.get("chain"))) {
    const chain = q.get("chain") as AccountChain;
    const hash = q.get("hash");
    const to = q.get("to");
    if (!hash) return { page: "atrace", chain, params: null };
    const rule = q.get("rule");
    const share = q.get("share");
    return {
      page: "atrace",
      chain,
      params: {
        chain,
        hash,
        to: to ?? "",
        token: q.get("token") || undefined,
        direction: q.get("dir") === "backward" ? "backward" : "forward",
        rule: RULES.includes(rule as AllocationRule) ? (rule as AllocationRule) : undefined,
        maxHops: num("hops"),
        maxAddresses: num("addrs"),
        maxHistory: num("hist"),
        min: q.get("min") ?? undefined,
        checkAddresses: q.get("check") === "0" ? false : undefined,
        share: share && /^\d+$/.test(share) ? share : undefined,
        mixed: q.get("mixed") ?? undefined,
        from: q.get("from") ?? undefined,
        asOf: num("asof"),
        run: q.get("run") === "1",
      },
    };
  }
  switch (parts[0]) {
    case "cases":
      return { page: "cases" };
    case "case":
      if (!parts[1]) return { page: "cases" };
      if (parts[2] === "trace" && parts[3]) return { page: "ctrace", id: parts[1], trace: parts[3] };
      return { page: "case", id: parts[1] };
    case "address":
      return parts[1] ? { page: "address", address: parts[1] } : { page: "home" };
    case "tx":
      return parts[1] ? { page: "tx", txid: parts[1] } : { page: "home" };
    case "labels":
      return { page: "labels", address: q.get("address") ?? undefined };
    case "trace": {
      const txid = q.get("txid");
      if (!txid) return { page: "trace", params: null };
      return {
        page: "trace",
        params: {
          txid,
          vout: num("vout"),
          to: q.get("to") ?? undefined,
          direction: q.get("dir") === "backward" ? "backward" : "forward",
          maxHops: num("hops"),
          maxTxs: num("txs"),
          minBtc: q.get("min") ?? undefined,
          checkAddresses: q.get("check") === "0" ? false : undefined,
          share: num("share"),
          mixed: q.get("mixed") ?? undefined,
          from: q.get("from") ?? undefined,
          asOf: num("asof"),
          run: q.get("run") === "1",
        },
      };
    }
    default:
      return { page: "home" };
  }
}

export function href(route: Route): string {
  switch (route.page) {
    case "home":
      return "#/";
    case "address":
      return `#/address/${encodeURIComponent(route.address)}`;
    case "tx":
      return `#/tx/${encodeURIComponent(route.txid)}`;
    case "labels":
      return route.address ? `#/labels?address=${encodeURIComponent(route.address)}` : "#/labels";
    case "cases":
      return "#/cases";
    case "case":
      return `#/case/${encodeURIComponent(route.id)}`;
    case "ctrace":
      return `#/case/${encodeURIComponent(route.id)}/trace/${encodeURIComponent(route.trace)}`;
    case "trace": {
      const p = route.params;
      if (!p) return "#/trace";
      const q = new URLSearchParams({ txid: p.txid, dir: p.direction });
      if (p.vout !== undefined) q.set("vout", String(p.vout));
      if (p.to) q.set("to", p.to);
      if (p.maxHops !== undefined) q.set("hops", String(p.maxHops));
      if (p.maxTxs !== undefined) q.set("txs", String(p.maxTxs));
      if (p.minBtc) q.set("min", p.minBtc);
      if (p.checkAddresses === false) q.set("check", "0");
      if (p.share !== undefined) q.set("share", String(p.share));
      if (p.mixed) q.set("mixed", p.mixed);
      if (p.from) q.set("from", p.from);
      if (p.asOf !== undefined) q.set("asof", String(p.asOf));
      if (p.run) q.set("run", "1");
      return `#/trace?${q.toString()}`;
    }
    case "atx":
      return `#/${route.chain}/tx/${encodeURIComponent(route.hash)}`;
    case "aaddress":
      return `#/${route.chain}/address/${encodeURIComponent(route.address)}`;
    case "atrace": {
      const p = route.params;
      if (!p) return `#/trace?chain=${route.chain}`;
      const q = new URLSearchParams({ chain: p.chain, hash: p.hash, to: p.to, dir: p.direction });
      if (p.token) q.set("token", p.token);
      if (p.rule && p.rule !== "pro_rata") q.set("rule", p.rule);
      if (p.maxHops !== undefined) q.set("hops", String(p.maxHops));
      if (p.maxAddresses !== undefined) q.set("addrs", String(p.maxAddresses));
      if (p.maxHistory !== undefined) q.set("hist", String(p.maxHistory));
      if (p.min) q.set("min", p.min);
      if (p.checkAddresses === false) q.set("check", "0");
      if (p.share) q.set("share", p.share);
      if (p.mixed) q.set("mixed", p.mixed);
      if (p.from) q.set("from", p.from);
      if (p.asOf !== undefined) q.set("asof", String(p.asOf));
      if (p.run) q.set("run", "1");
      return `#/trace?${q.toString()}`;
    }
  }
}

/** Account trace limits used when a link does not give them (the engine's defaults). */
export const DEFAULT_MAX_ADDRESSES = 60;
export const DEFAULT_MAX_HISTORY = 2_000;

/** Two account trace links describe the same trace (ignoring order, case, defaults, `run`). */
export function sameAccountTrace(a: AccountTraceParams, b: AccountTraceParams): boolean {
  const key = (p: AccountTraceParams) =>
    [
      p.chain,
      p.hash.toLowerCase().replace(/^0x/, ""),
      p.chain === "ethereum" ? p.to.toLowerCase() : p.to,
      p.chain === "ethereum" ? (p.token ?? "").toLowerCase() : (p.token ?? ""),
      p.direction,
      p.rule ?? "pro_rata",
      p.maxHops ?? DEFAULT_MAX_HOPS,
      p.maxAddresses ?? DEFAULT_MAX_ADDRESSES,
      p.maxHistory ?? DEFAULT_MAX_HISTORY,
      p.min ?? "",
      p.checkAddresses === false ? "0" : "",
      p.share ?? "",
      p.mixed ?? "",
      p.asOf ?? "",
    ].join("|");
  return key(a) === key(b);
}

/**
 * Account trace parameters that start over from a seed as the report writes it
 * ("hash → address (SYMBOL)"). The token contract is not in the text: it is taken from the
 * assets the caller knows by that symbol (none for the native coin's symbol).
 */
export function paramsForAccountSeed(
  seed: string,
  chain: AccountChain,
  direction: Direction,
  tokens: { symbol: string; contract: string | null }[],
): AccountTraceParams | null {
  const m = /^(\S+) → (\S+)(?: \(([^()]*)\))?$/.exec(seed.trim());
  if (!m) return null;
  const [, hash = "", to = "", symbol] = m;
  if (!/^(0x)?[0-9a-fA-F]{64}$/.test(hash)) return null;
  const native = chain === "ethereum" ? "ETH" : "TRX";
  let token: string | undefined;
  if (symbol && symbol !== native) {
    const found = tokens.find((t) => t.symbol === symbol && t.contract);
    if (!found) return null;
    token = found.contract!;
  }
  return { chain, hash, to, token, direction, run: true };
}

/**
 * The record a continuation carries: the chain of seeds from the first trace to the one it
 * continues ("first > … > previous").
 */
export function continuationTrail(report: { seed: string; config: { continued_from?: string | null } }): string {
  return report.config.continued_from ? `${report.config.continued_from} > ${report.seed}` : report.seed;
}

/** Trace parameters that start over from a seed as the report writes it. */
export function paramsForSeed(seed: string, direction: Direction): TraceParams | null {
  const [tx = "", to] = seed.split(" → ");
  const [txid = "", vout] = tx.split(":");
  if (!/^[0-9a-f]{64}$/i.test(txid)) return null;
  return {
    txid,
    vout: vout !== undefined && /^\d+$/.test(vout) ? Number(vout) : undefined,
    to: to || undefined,
    direction,
    run: true,
  };
}

/** Trace limits used when a link does not give them. */
export const DEFAULT_MAX_HOPS = 8;
export const DEFAULT_MAX_TXS = 100;

/** Two trace links describe the same trace (ignoring parameter order, defaults and `run`). */
export function sameTrace(a: TraceParams, b: TraceParams): boolean {
  const key = (p: TraceParams) =>
    [
      p.txid.toLowerCase(),
      p.vout ?? "",
      p.to ?? "",
      p.direction,
      p.maxHops ?? DEFAULT_MAX_HOPS,
      p.maxTxs ?? DEFAULT_MAX_TXS,
      p.minBtc ?? "",
      p.checkAddresses === false ? "0" : "",
      p.share ?? "",
      p.mixed ?? "",
      p.asOf ?? "",
    ].join("|");
  return key(a) === key(b);
}

export function go(route: Route): void {
  window.location.hash = href(route);
}

export function useRoute(): Route {
  const [route, setRoute] = useState(() => parseRoute(window.location.hash));
  useEffect(() => {
    const on = () => setRoute(parseRoute(window.location.hash));
    window.addEventListener("hashchange", on);
    return () => window.removeEventListener("hashchange", on);
  }, []);
  return route;
}
