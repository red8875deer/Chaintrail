// Mock mode (`?mock=1`): answers from responses recorded from the real service.
// Lets the app be demoed and its UI tested without network access.
//
// Ethereum and Tron: real recordings (fixtures/eth_*.json, tron_*.json; the court cases of
// docs/TRACING.md §7) answer requests for their own transaction or address; everything else
// gets the *synthetic* answers (fixtures/synthetic-*.json: the real service and trace engine
// on made-up chain data, crates/ct-service/examples/synthetic_ui_fixtures.rs), which cover
// swaps, Poison and backward cases the recordings do not.

import type { Commands } from "./types";
import status from "../../fixtures/status.json";
import resolveAddress from "../../fixtures/resolve_address.json";
import address from "../../fixtures/btc_address.json";
import txCoinjoin from "../../fixtures/btc_tx_coinjoin.json";
import txPayment from "../../fixtures/btc_tx_payment.json";
import traceForward from "../../fixtures/btc_trace_forward.json";
import traceBackward from "../../fixtures/btc_trace_backward.json";
import labelLookup from "../../fixtures/label_lookup.json";
import labelPacks from "../../fixtures/label_packs.json";
import ethTxPayment from "../../fixtures/synthetic-eth_tx_payment.json";
import ethTxSwap from "../../fixtures/synthetic-eth_tx_swap.json";
import ethTxFailed from "../../fixtures/synthetic-eth_tx_failed.json";
import tronTxPayment from "../../fixtures/synthetic-tron_tx_payment.json";
import ethAddress from "../../fixtures/synthetic-eth_address.json";
import ethAddressPage2 from "../../fixtures/synthetic-eth_address_page2.json";
import tronAddress from "../../fixtures/synthetic-tron_address.json";
import ethTxExchange10 from "../../fixtures/eth_tx_exchange10.json";
import ethAddressDp171 from "../../fixtures/eth_address_dp171.json";
import tronTxHamas from "../../fixtures/tron_tx_hamas.json";
import tronAddressTp36 from "../../fixtures/tron_address_tp36.json";
import tronTxSdny from "../../fixtures/tron_tx_sdny.json";

/** Real account traces, by seed transaction and direction (loaded only when asked for). */
const REAL_TRACES: Record<string, () => Promise<{ default: unknown }>> = {
  "0x8de5a8ae18cc347467ee9729cfdc6d705a39dac10abb05d6c050f01cd3098e1b|forward": () =>
    import("../../fixtures/eth_trace_exchange10.json"),
  "06c0bbde913f3e24d5ccdf4698c5ed04d6c2949c62badf0eae45523e7c820e23|forward": () =>
    import("../../fixtures/tron_trace_hamas.json"),
  "80505904047bb62bcb555ae37dcf70c897661346d36a75c25e1abadcad2d0ec6|backward": () =>
    import("../../fixtures/tron_trace_sdny.json"),
};

/** Real Tron transactions (ids look like Bitcoin ones: these are answered as Tron). */
const REAL_TRON_TXS = new Map<string, unknown>([
  [tronTxHamas.hash, tronTxHamas],
  [tronTxSdny.hash, tronTxSdny],
]);
const TRON_TXS = new Set([tronTxPayment.hash, ...REAL_TRON_TXS.keys()]);

const delay = (ms: number) => new Promise((r) => setTimeout(r, ms));

export async function mockCall<K extends keyof Commands>(
  name: K,
  req: Commands[K][0],
): Promise<unknown> {
  await delay(name === "btc_trace" || name === "account_trace" ? 600 : 120);
  if (String(name).startsWith("case_")) {
    const { mockCaseCall } = await import("./mockCases");
    return mockCaseCall(name, req);
  }
  switch (name) {
    case "status":
      return status;
    case "resolve": {
      const q = String((req as { query: string }).query).trim();
      if (/^0x[0-9a-fA-F]{64}$/i.test(q)) return { kind: "transaction", txid: q.toLowerCase(), chain: "ethereum" };
      if (/^[0-9a-fA-F]{64}$/.test(q))
        return { kind: "transaction", txid: q.toLowerCase(), chain: TRON_TXS.has(q.toLowerCase()) ? "tron" : "bitcoin" };
      if (/^0x[0-9a-fA-F]{40}$/i.test(q)) return { kind: "address", chain: "ethereum", address: q.toLowerCase(), supported: true };
      if (/^T[1-9A-HJ-NP-Za-km-z]{33}$/.test(q)) return { kind: "address", chain: "tron", address: q, supported: true };
      if (q.length > 25) return { ...resolveAddress, address: q };
      throw { kind: "invalid_input", message: "Not a transaction id or a supported address." };
    }
    case "account_tx": {
      const r = req as { chain: string; hash: string };
      if (r.chain === "tron") return REAL_TRON_TXS.get(r.hash.trim().toLowerCase()) ?? tronTxPayment;
      const h = r.hash.toLowerCase();
      if (h === ethTxExchange10.hash) return ethTxExchange10;
      return h === ethTxSwap.hash ? ethTxSwap : h === ethTxFailed.hash ? ethTxFailed : ethTxPayment;
    }
    case "account_address": {
      const r = req as { chain: string; address: string; cursor?: string | null };
      if (r.address.toLowerCase() === ethAddressDp171.address) return ethAddressDp171;
      if (r.address === tronAddressTp36.address) return tronAddressTp36;
      if (r.chain === "tron") return tronAddress;
      return r.cursor ? ethAddressPage2 : ethAddress;
    }
    case "account_trace": {
      // Loaded only when asked for.
      const r = req as { chain: string; hash: string; direction: string; rule?: string | null };
      const real = REAL_TRACES[`${r.hash.trim().toLowerCase()}|${r.direction}`];
      if (real && (r.rule ?? "pro_rata") === "pro_rata") return (await real()).default;
      const back = r.direction === "backward";
      const file =
        r.chain === "tron"
          ? back
            ? import("../../fixtures/synthetic-tron_trace_backward.json")
            : import("../../fixtures/synthetic-tron_trace_forward.json")
          : back
            ? import("../../fixtures/synthetic-eth_trace_backward.json")
            : r.rule === "poison"
              ? import("../../fixtures/synthetic-eth_trace_forward_poison.json")
              : import("../../fixtures/synthetic-eth_trace_forward.json");
      return (await file).default;
    }
    case "btc_address":
      return address;
    case "btc_tx":
      return (req as { txid: string }).txid.startsWith("272e8b2d") ? txCoinjoin : txPayment;
    case "btc_trace": {
      // Larger recorded traces, loaded only when asked for (demos and browser tests).
      const r = req as { txid: string; direction: string };
      const big: Record<string, () => Promise<{ default: unknown }>> = {
        f4184fc5: () => import("../../fixtures/btc_trace_large.json"),
        "3f036ff8": () => import("../../fixtures/btc_trace_fanin.json"),
        a82d6098: () => import("../../fixtures/btc_trace_chain.json"),
        "628fb3f0": () => import("../../fixtures/btc_trace_alloutputs.json"),
      };
      const load = big[r.txid.slice(0, 8)];
      if (load) return (await load()).default;
      return r.direction === "backward" ? traceBackward : traceForward;
    }
    case "label_lookup":
      return labelLookup;
    case "label_packs":
      return labelPacks;
    case "label_add":
      return labelLookup;
    case "update_ofac":
      return {
        as_of: "2026-11-23",
        addresses: 1027,
        entries: 113,
        unsupported: {},
        reassigned: [],
        invalid: [],
        path: "(mock)",
      };
  }
  throw { kind: "not_found", message: `unknown command ${String(name)}` };
}
