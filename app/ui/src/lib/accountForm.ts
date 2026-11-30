// The Ethereum/Tron trace form: what was typed, checked and turned into a request (pure,
// unit-tested; the page is views/AccountTraceView.tsx).

import type { AccountChain, AccountTraceRequest, AllocationRule } from "../api/types";
import { CHAIN_NAMES, NATIVE } from "./assets";
import { extractId, formatInt, isAccountTxHash, looksLikeAccountAddress, looksLikeAddress, parseUnits } from "./format";
import { type AccountTraceParams, DEFAULT_MAX_ADDRESSES, DEFAULT_MAX_HISTORY, DEFAULT_MAX_HOPS } from "./route";

export interface FormState {
  hash: string;
  to: string;
  /** Token contract; empty for the native coin. */
  token: string;
  direction: "forward" | "backward";
  rule: AllocationRule;
  maxHops: string;
  maxAddresses: string;
  maxHistory: string;
  /** Minimum branch, as typed in the traced asset. */
  min: string;
  checkAddresses: boolean;
  /** Continuing an earlier trace: its share (base units) and earlier mixing. */
  share?: string;
  mixed?: string;
  from?: string;
  /** Trace as the chain stood at this block (a saved trace re-run at its recorded tip). */
  asOf?: number;
  /** Limits came with a link: a new transaction starts from the defaults again. */
  linkLimits?: boolean;
}

export const DEFAULT_LIMITS = {
  maxHops: String(DEFAULT_MAX_HOPS),
  maxAddresses: String(DEFAULT_MAX_ADDRESSES),
  maxHistory: String(DEFAULT_MAX_HISTORY),
  min: "",
  checkAddresses: true,
};

export function fromParams(p: AccountTraceParams | null): FormState {
  return {
    hash: p?.hash ?? "",
    to: p?.to ?? "",
    token: p?.token ?? "",
    direction: p?.direction ?? "forward",
    rule: p?.rule ?? "pro_rata",
    maxHops: String(p?.maxHops ?? DEFAULT_MAX_HOPS),
    maxAddresses: String(p?.maxAddresses ?? DEFAULT_MAX_ADDRESSES),
    maxHistory: String(p?.maxHistory ?? DEFAULT_MAX_HISTORY),
    min: p?.min ?? "",
    checkAddresses: p?.checkAddresses ?? true,
    share: p?.share,
    mixed: p?.mixed,
    from: p?.from,
    asOf: p?.asOf,
    linkLimits:
      p !== null &&
      ((p.maxHops ?? DEFAULT_MAX_HOPS) !== DEFAULT_MAX_HOPS ||
        (p.maxAddresses ?? DEFAULT_MAX_ADDRESSES) !== DEFAULT_MAX_ADDRESSES ||
        (p.maxHistory ?? DEFAULT_MAX_HISTORY) !== DEFAULT_MAX_HISTORY ||
        !!p.min ||
        p.checkAddresses === false),
  };
}

/** Limits that differ from the defaults, in words. */
export function customLimits(f: FormState, symbol: string): string[] {
  const out: string[] = [];
  if (f.maxHops.trim() && f.maxHops.trim() !== String(DEFAULT_MAX_HOPS)) out.push(`max hops ${f.maxHops.trim()}`);
  if (f.maxAddresses.trim() && f.maxAddresses.trim() !== String(DEFAULT_MAX_ADDRESSES))
    out.push(`max addresses ${f.maxAddresses.trim()}`);
  if (f.maxHistory.trim() && f.maxHistory.trim() !== String(DEFAULT_MAX_HISTORY))
    out.push(`history limit ${f.maxHistory.trim()}`);
  if (f.min.trim()) out.push(`branches under ${f.min.trim()} ${symbol} ignored`);
  if (!f.checkAddresses) out.push("address checks off");
  return out;
}

/** The address forms of each chain. */
function validAddress(chain: AccountChain, a: string): boolean {
  return chain === "ethereum" ? /^0[xX][0-9a-fA-F]{40}$/.test(a) : /^T[1-9A-HJ-NP-Za-km-z]{33}$/.test(a);
}

/** Checks what was typed; `decimals` of the traced asset are needed only for a minimum. */
export function toAccountRequest(chain: AccountChain, f: FormState, decimals: number | null): AccountTraceRequest | string {
  const hash = extractId(f.hash);
  if (!isAccountTxHash(hash)) {
    if (looksLikeAccountAddress(hash) || looksLikeAddress(hash))
      return "That is an address, not a transaction hash. Look it up with the search at the top to see its activity, then trace one of its transfers.";
    return `Enter a ${CHAIN_NAMES[chain]} transaction hash: ${chain === "ethereum" ? "0x and " : ""}64 characters, 0–9 and a–f.`;
  }
  if (chain === "tron" && /^0[xX]/.test(hash)) return "Tron transaction hashes have no 0x: that looks like an Ethereum hash. Choose Ethereum above.";
  const to = f.to.trim();
  if (!to) return "Enter the address the transaction paid (the recipient whose funds are traced).";
  if (!validAddress(chain, to)) return `The recipient must be a ${CHAIN_NAMES[chain]} address (${chain === "ethereum" ? "0x and 40 hex characters" : "T and 33 characters"}).`;
  const token = f.token.trim();
  if (token && !validAddress(chain, token)) return `The token must be a ${CHAIN_NAMES[chain]} contract address, or empty for ${NATIVE[chain].symbol}.`;
  const limit = (s: string, name: string, lo: number, hi: number, d: number): number | string => {
    if (!s.trim()) return d;
    if (!/^\d+$/.test(s.trim())) return `${name} must be a whole number.`;
    const n = Number(s.trim());
    return n < lo || n > hi ? `${name} must be between ${formatInt(lo)} and ${formatInt(hi)}.` : n;
  };
  // Limits are checked, never changed silently (the same ranges as the service).
  const hops = limit(f.maxHops, "Max hops", 1, 100, DEFAULT_MAX_HOPS);
  if (typeof hops === "string") return hops;
  const addresses = limit(f.maxAddresses, "Max addresses", 1, 2_000, DEFAULT_MAX_ADDRESSES);
  if (typeof addresses === "string") return addresses;
  const historyLimit = limit(f.maxHistory, "History limit", 10, 100_000, DEFAULT_MAX_HISTORY);
  if (typeof historyLimit === "string") return historyLimit;
  let min: bigint | null = null;
  if (f.min.trim()) {
    if (decimals === null)
      return "The traced token's decimals are not known yet (its transaction could not be loaded): leave the minimum empty, or try again.";
    min = parseUnits(f.min, decimals);
    if (min === null) return `The minimum must be an amount with at most ${decimals} decimals, e.g. 0.5 (or 0,5).`;
  }
  return {
    chain,
    hash,
    to,
    token: token || null,
    direction: f.direction,
    max_hops: hops,
    max_addresses: addresses,
    max_history: historyLimit,
    min_units: min !== null ? min.toString() : null,
    rule: f.rule,
    check_addresses: f.checkAddresses,
    share_units: f.share ?? null,
    mixed_in: f.mixed ?? null,
    continued_from: f.from ?? null,
    as_of_height: f.asOf ?? null,
  };
}

