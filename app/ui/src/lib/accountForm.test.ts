import { describe, expect, it } from "vitest";
import { customLimits, fromParams, toAccountRequest } from "./accountForm";

const H = `0x${"ab".repeat(32)}`;
const TO = "0x57efff6c3ef1891662c04adfd0fb92aeda736456";
const USDT = "0xdac17f958d2ee523a2206206994597c13d831ec7";
const form = (over = {}) => ({ ...fromParams({ chain: "ethereum", hash: H, to: TO, token: USDT, direction: "forward" }), ...over });

describe("account trace form", () => {
  it("builds the request: seed, rule, limits, minimum in base units of the traced asset", () => {
    const r = toAccountRequest("ethereum", form({ rule: "fifo", min: "0.5", maxHops: "5" }), 6);
    expect(r).toMatchObject({
      chain: "ethereum",
      hash: H,
      to: TO,
      token: USDT,
      direction: "forward",
      rule: "fifo",
      max_hops: 5,
      max_addresses: 60,
      max_history: 2000,
      min_units: "500000",
    });
  });

  it("keeps a continuation's share and mixing as given (base units, any size)", () => {
    const share = "340282366920938463463374607431768211455";
    const r = toAccountRequest("ethereum", form({ share, mixed: H, from: `${H} → ${TO} (USDT)` }), 6);
    expect(r).toMatchObject({ share_units: share, mixed_in: H, continued_from: `${H} → ${TO} (USDT)` });
  });

  it("says what is wrong instead of guessing", () => {
    expect(toAccountRequest("ethereum", form({ hash: "nope" }), 6)).toMatch(/transaction hash/);
    expect(toAccountRequest("ethereum", form({ hash: TO }), 6)).toMatch(/address, not a transaction hash/);
    expect(toAccountRequest("tron", form({ to: "TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t" }), 6)).toMatch(/no 0x/);
    expect(toAccountRequest("ethereum", form({ to: "" }), 6)).toMatch(/address the transaction paid/);
    expect(toAccountRequest("ethereum", form({ to: "TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t" }), 6)).toMatch(/Ethereum address/);
    expect(toAccountRequest("ethereum", form({ token: "USDT" }), 6)).toMatch(/contract address/);
    expect(toAccountRequest("ethereum", form({ maxHops: "0" }), 6)).toMatch(/between 1 and 100/);
    expect(toAccountRequest("ethereum", form({ maxAddresses: "5000" }), 6)).toMatch(/between 1 and 2,000/);
    expect(toAccountRequest("ethereum", form({ maxHistory: "5" }), 6)).toMatch(/between 10 and 100,000/);
    expect(toAccountRequest("ethereum", form({ min: "0.1234567" }), 6)).toMatch(/at most 6 decimals/);
    expect(toAccountRequest("ethereum", form({ min: "1" }), null)).toMatch(/decimals are not known/);
  });

  it("accepts Tron hashes without 0x and the native coin without a token", () => {
    const tron = { ...form(), hash: "cd".repeat(32), to: "TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t", token: "" };
    expect(toAccountRequest("tron", tron, null)).toMatchObject({ chain: "tron", token: null, min_units: null });
  });

  it("names limits that are not the defaults", () => {
    expect(customLimits(form(), "USDT")).toEqual([]);
    expect(customLimits(form({ maxAddresses: "200", min: "10", checkAddresses: false }), "USDT")).toEqual([
      "max addresses 200",
      "branches under 10 USDT ignored",
      "address checks off",
    ]);
  });
});
