import { describe, expect, it } from "vitest";
import type { CaseFile, CaseTraceEntry } from "../api/types";
import { annotationOf, normalizeItem, rerunRoute } from "./cases";
import { href, parseRoute } from "./route";

const T = "fc78327d4e46dac01dc313067b1ac7f274cdb3a07ea9f28f6f71473145f1b264";

function entry(over: Partial<CaseTraceEntry>): CaseTraceEntry {
  return {
    id: "t1",
    kind: "bitcoin",
    title: "x",
    note: "",
    saved_at: 0,
    chain: "bitcoin",
    direction: "forward",
    seed: `${T}:1`,
    seed_amount: "100",
    symbol: "BTC",
    decimals: 8,
    leads: 1,
    endpoints: 1,
    partial: false,
    generated_at: 0,
    tip_height: null,
    label_digest: null,
    app_version: null,
    continued_from: null,
    request: { txid: T, direction: "forward" },
    ...over,
  };
}

describe("case links", () => {
  it("round-trip through href and parseRoute", () => {
    for (const r of [{ page: "cases" }, { page: "case", id: "2026-11-29-a1b2c3" }, { page: "ctrace", id: "2026-11-29-a1b2c3", trace: "t12" }] as const)
      expect(parseRoute(href(r))).toEqual(r);
    expect(parseRoute("#/case/")).toEqual({ page: "cases" });
  });
});

describe("a saved trace runs again with the same settings", () => {
  it("Bitcoin: every setting, the minimum as it would be typed", () => {
    const r = rerunRoute(entry({}), {
      txid: T,
      vout: 1,
      direction: "backward",
      max_hops: 3,
      max_txs: 250,
      min_sats: 100_000,
      check_addresses: false,
      share_sats: 5000,
      mixed_in: T,
      continued_from: `${T}:0`,
    });
    expect(r).toEqual({
      page: "trace",
      params: {
        txid: T,
        vout: 1,
        to: undefined,
        direction: "backward",
        maxHops: 3,
        maxTxs: 250,
        minBtc: "0.001",
        checkAddresses: false,
        share: 5000,
        mixed: T,
        from: `${T}:0`,
        run: true,
      },
    });
  });

  it("Ethereum and Tron: the token, the rule and the minimum in the traced asset", () => {
    const e = entry({ kind: "account", chain: "tron", decimals: 6, symbol: "USDT" });
    const r = rerunRoute(e, {
      chain: "tron",
      hash: T,
      to: "TP36aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      token: "TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t",
      direction: "forward",
      rule: "fifo",
      min_units: "2500000",
      check_addresses: null,
    });
    expect(r?.page).toBe("atrace");
    if (r?.page === "atrace")
      expect(r.params).toMatchObject({ chain: "tron", token: "TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t", rule: "fifo", min: "2.5", run: true });
    // A whole number stays whole.
    const whole = rerunRoute(e, { chain: "tron", hash: T, to: "T", direction: "forward", min_units: "3000000" });
    expect(whole?.page === "atrace" && whole.params?.min).toBe("3");
  });
});

describe("a saved trace runs again as of its recorded block", () => {
  it("carries the block through the link, and the form's request", () => {
    const r = rerunRoute(entry({}), { txid: T, vout: 1, direction: "forward" }, 926_000);
    expect(r?.page === "trace" && r.params?.asOf).toBe(926_000);
    // The link keeps it; with today's data there is none.
    expect(parseRoute(href(r!))).toEqual(r);
    const today = rerunRoute(entry({}), { txid: T, vout: 1, direction: "forward" });
    expect(today?.page === "trace" && today.params?.asOf).toBeUndefined();
    const e = entry({ kind: "account", chain: "ethereum", decimals: 6, symbol: "USDT" });
    const a = rerunRoute(e, { chain: "ethereum", hash: T, to: "0x01", direction: "forward" }, 24_000_000);
    expect(a?.page === "atrace" && a.params?.asOf).toBe(24_000_000);
    expect(parseRoute(href(a!))).toEqual(a);
  });
});

describe("notes are found however the id was typed", () => {
  const file = {
    annotations: [
      { chain: "ethereum", target: "address", item: "0xabcdef0000000000000000000000000000000001", note: "victim", updated_at: 0 },
      { chain: "bitcoin", target: "transaction", item: T, note: "ransom", updated_at: 0 },
    ],
  } as unknown as CaseFile;

  it("matches case-insensitive ids where the chain allows", () => {
    expect(annotationOf(file, "ethereum", "address", "0xABCDEF0000000000000000000000000000000001")?.note).toBe("victim");
    expect(annotationOf(file, "bitcoin", "transaction", T.toUpperCase())?.note).toBe("ransom");
    expect(annotationOf(file, "tron", "transaction", T)).toBeUndefined();
    expect(annotationOf(null, "bitcoin", "transaction", T)).toBeUndefined();
  });

  it("normalises as the service does", () => {
    expect(normalizeItem("ethereum", "transaction", `0X${T.toUpperCase()}`)).toBe(`0x${T}`);
    expect(normalizeItem("tron", "transaction", ` ${T} `)).toBe(T);
    // Tron and Bitcoin addresses are case-sensitive.
    expect(normalizeItem("tron", "address", "TAbC")).toBe("TAbC");
  });
});
