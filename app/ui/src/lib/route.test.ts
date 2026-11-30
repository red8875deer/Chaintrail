import { describe, expect, it } from "vitest";
import { continuationTrail, href, paramsForAccountSeed, paramsForSeed, parseRoute, sameAccountTrace, sameTrace } from "./route";

const T = "fc78327d4e46dac01dc313067b1ac7f274cdb3a07ea9f28f6f71473145f1b264";

describe("trace links", () => {
  it("round-trip through href and parseRoute, including run", () => {
    const params = { txid: T, vout: 1, direction: "forward" as const, maxHops: 8, run: true };
    const r = parseRoute(href({ page: "trace", params }));
    expect(r.page).toBe("trace");
    if (r.page === "trace") expect(r.params).toMatchObject(params);
  });

  it("treat links that differ only in order, case, defaults or run as the same trace", () => {
    const a = parseRoute(`#/trace?dir=forward&txid=${T.toUpperCase()}&vout=1&run=1`);
    const b = parseRoute(`#/trace?txid=${T}&vout=1&dir=forward&hops=8&txs=100`);
    expect(a.page === "trace" && b.page === "trace" && sameTrace(a.params!, b.params!)).toBe(true);
  });

  it("tell different traces apart", () => {
    const base = { txid: T, direction: "forward" as const };
    expect(sameTrace(base, { ...base, vout: 1 })).toBe(false);
    expect(sameTrace(base, { ...base, direction: "backward" })).toBe(false);
    expect(sameTrace(base, { ...base, maxHops: 12 })).toBe(false);
  });
});

describe("traces as of a block", () => {
  it("are other traces than the same seed on today's chain", () => {
    const p = { txid: "a".repeat(64), direction: "forward" as const, run: true };
    expect(sameTrace(p, { ...p, asOf: 900_000 })).toBe(false);
    expect(sameTrace({ ...p, asOf: 900_000 }, { ...p, asOf: 900_000, run: false })).toBe(true);
    const r = parseRoute(href({ page: "trace", params: { ...p, asOf: 900_000 } }));
    expect(r.page === "trace" && r.params?.asOf).toBe(900_000);
  });
});

describe("continuations keep the whole trail", () => {
  it("adds the current seed to the chain it continued", () => {
    expect(continuationTrail({ seed: `${T}:1`, config: { continued_from: null } })).toBe(`${T}:1`);
    expect(continuationTrail({ seed: `${T}:2`, config: { continued_from: `${T}:1` } })).toBe(`${T}:1 > ${T}:2`);
  });

  it("starts over from a seed as the report writes it", () => {
    expect(paramsForSeed(`${T}:3`, "forward")).toMatchObject({ txid: T, vout: 3, direction: "forward", run: true });
    expect(paramsForSeed(`${T} → 1BvBMSEYstWetqTFn5Au4m4GFg7xJaNVN2`, "backward")).toMatchObject({
      txid: T,
      to: "1BvBMSEYstWetqTFn5Au4m4GFg7xJaNVN2",
      direction: "backward",
    });
    expect(paramsForSeed("nope", "forward")).toBeNull();
  });
});

describe("account-chain links carry the chain", () => {
  const H = `0x${"ab".repeat(32)}`;
  const TO = "0x57efff6c3ef1891662c04adfd0fb92aeda736456";
  const USDT = "0xdac17f958d2ee523a2206206994597c13d831ec7";

  it("route transactions and addresses by chain; Bitcoin links are unchanged", () => {
    expect(parseRoute(`#/ethereum/tx/${H}`)).toEqual({ page: "atx", chain: "ethereum", hash: H });
    expect(parseRoute("#/tron/address/TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t")).toEqual({
      page: "aaddress",
      chain: "tron",
      address: "TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t",
    });
    expect(href({ page: "atx", chain: "tron", hash: "cd".repeat(32) })).toBe(`#/tron/tx/${"cd".repeat(32)}`);
    expect(parseRoute(`#/tx/${T}`)).toEqual({ page: "tx", txid: T });
    expect(parseRoute(`#/trace?txid=${T}&dir=forward`).page).toBe("trace");
    expect(parseRoute("#/solana/tx/abc").page).toBe("home");
  });

  it("round-trip account traces with asset, rule, limits and continuation", () => {
    const params = {
      chain: "ethereum" as const,
      hash: H,
      to: TO,
      token: USDT,
      direction: "backward" as const,
      rule: "libr" as const,
      maxHops: 5,
      maxAddresses: 100,
      maxHistory: 5000,
      min: "0.5",
      checkAddresses: false,
      share: "340282366920938463463374607431768211455",
      mixed: H,
      from: `${H} → ${TO} (USDT)`,
      run: true,
    };
    const r = parseRoute(href({ page: "atrace", chain: "ethereum", params }));
    expect(r).toEqual({ page: "atrace", chain: "ethereum", params });
    expect(parseRoute("#/trace?chain=tron")).toEqual({ page: "atrace", chain: "tron", params: null });
    // Pro-rata is the default and not written; unknown rules are ignored.
    expect(href({ page: "atrace", chain: "ethereum", params: { ...params, rule: "pro_rata" } })).not.toContain("rule=");
    const odd = parseRoute(`#/trace?chain=ethereum&hash=${H}&to=${TO}&rule=everything&share=1.5`);
    expect(odd.page === "atrace" && odd.params?.rule).toBeUndefined();
    expect(odd.page === "atrace" && odd.params?.share).toBeUndefined();
  });

  it("treat links that differ only in case, defaults or run as the same account trace", () => {
    const a = { chain: "ethereum" as const, hash: H.toUpperCase().replace("0X", "0x"), to: TO.toUpperCase().replace("0X", "0x"), token: USDT, direction: "forward" as const, run: true };
    const b = { chain: "ethereum" as const, hash: H, to: TO, token: USDT, direction: "forward" as const, rule: "pro_rata" as const, maxHops: 8, maxAddresses: 60, maxHistory: 2000 };
    expect(sameAccountTrace(a, b)).toBe(true);
    expect(sameAccountTrace(a, { ...b, rule: "fifo" })).toBe(false);
    expect(sameAccountTrace(a, { ...b, token: undefined })).toBe(false);
  });

  it("start over from an account seed, finding the token by its symbol", () => {
    const tokens = [{ symbol: "USDT", contract: USDT }];
    expect(paramsForAccountSeed(`${H} → ${TO} (USDT)`, "ethereum", "forward", tokens)).toMatchObject({ hash: H, to: TO, token: USDT });
    expect(paramsForAccountSeed(`${H} → ${TO} (ETH)`, "ethereum", "forward", tokens)?.token).toBeUndefined();
    expect(paramsForAccountSeed(`${H} → ${TO} (USDC)`, "ethereum", "forward", tokens)).toBeNull();
    expect(paramsForAccountSeed("nope", "ethereum", "forward", tokens)).toBeNull();
  });
});
