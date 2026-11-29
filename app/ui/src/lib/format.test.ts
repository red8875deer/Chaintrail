import { describe, expect, it } from "vitest";
import { btcParts, formatBtc, formatBtcShort, formatShare, looksLikeAddress, parseBtc, shortId, shortSeed, csvCell } from "./format";

describe("BTC formatting (integer maths only)", () => {
  it("formats sats exactly", () => {
    expect(formatBtc(7_499_998_307)).toBe("74.99998307");
    expect(formatBtc(100_000_000)).toBe("1.00");
    expect(formatBtc(1)).toBe("0.00000001");
    expect(formatBtc(-150_000)).toBe("-0.0015");
    expect(formatBtc("2100000000000000")).toBe("21,000,000.00");
  });
  it("splits faint trailing zeros", () => {
    expect(btcParts(7_500_000_000)).toEqual({ sign: "", whole: "75", decimals: "00", zeros: "000000" });
  });
  it("rounds compact labels half up", () => {
    expect(formatBtcShort(6_369_998_561)).toBe("63.70");
    expect(formatBtcShort(4_976_631)).toBe("0.0498");
    expect(formatBtcShort(1_693)).toBe("0.00001693");
  });
  it("parses typed amounts", () => {
    expect(parseBtc("0.5")).toBe(50_000_000n);
    expect(parseBtc("1,000.25")).toBe(100_025_000_000n);
    expect(parseBtc(".00000001")).toBe(1n);
    expect(parseBtc("0.000000001")).toBeNull();
    expect(parseBtc("abc")).toBeNull();
  });
  it("computes shares from integers", () => {
    expect(formatShare(5_828_827_793, 7_499_998_307)).toBe("77.72%");
    expect(formatShare(1, 3)).toBe("33.33%");
    expect(formatShare(1, 1_000_000)).toBe("<0.01%");
    expect(formatShare(23_605_965_105n, 23_605_985_034n)).toBe(">99.99%");
    expect(formatShare(5, 5)).toBe("100.00%");
    expect(formatShare(1, 0)).toBe("–");
  });
  it("shortens ids and quotes CSV", () => {
    expect(shortId("fc78327d4e46dac01dc313067b1ac7f274cdb3a07ea9f28f6f71473145f1b264")).toBe("fc78327d…f1b264");
    expect(csvCell('a "b", c')).toBe('"a ""b"", c"');
  });
});

describe("parseBtc with commas", () => {
  it("reads a decimal comma and thousands separators, and rejects ambiguous input", async () => {
    const { parseBtc } = await import("./format");
    expect(parseBtc("0,5")).toBe(50_000_000n);
    expect(parseBtc("1,000")).toBe(100_000_000_000n);
    expect(parseBtc("1,000.5")).toBe(100_050_000_000n);
    expect(parseBtc("0,500,1")).toBeNull();
    expect(parseBtc("1,0.5")).toBeNull();
  });
});

describe("extractId", () => {
  it("finds a txid or address in an explorer link", async () => {
    const { extractId } = await import("./format");
    const t = "fc78327d4e46dac01dc313067b1ac7f274cdb3a07ea9f28f6f71473145f1b264";
    expect(extractId(`https://mempool.space/tx/${t}#vout=1`)).toBe(t);
    expect(extractId(`  ${t} `)).toBe(t);
    expect(extractId("https://mempool.space/address/bc1qnhx6u3af9qyyy5rrtfldlhjxuayp4axscqqf3r")).toBe(
      "bc1qnhx6u3af9qyyy5rrtfldlhjxuayp4axscqqf3r",
    );
    expect(extractId("1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa")).toBe("1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa");
  });
});

describe("csvCell", () => {
  it("neutralises spreadsheet formulas in text", async () => {
    const { csvCell } = await import("./format");
    expect(csvCell('=HYPERLINK("http://x")')).toBe(`"'=HYPERLINK(""http://x"")"`);
    expect(csvCell("@cmd")).toBe("'@cmd");
    expect(csvCell("Zürich, CH")).toBe('"Zürich, CH"');
    expect(csvCell(-5)).toBe("-5");
  });
});

describe("looksLikeAddress", () => {
  it("tells addresses from transaction ids", () => {
    expect(looksLikeAddress("1BvBMSEYstWetqTFn5Au4m4GFg7xJaNVN2")).toBe(true);
    expect(looksLikeAddress("3J98t1WpEZ73CNmQviecrnyiWrnqRhWNLy")).toBe(true);
    expect(looksLikeAddress("bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq")).toBe(true);
    expect(looksLikeAddress("3f036ff88bb851b57a1e28780dbce35a6457a8b57995c095b55b3b0cf48ba9fd")).toBe(false);
    expect(looksLikeAddress("1f036ff88bb851b57a1e28780dbce35a6457a8b57995c095b55b3b0cf48ba9fd")).toBe(false);
    expect(looksLikeAddress("not an id")).toBe(false);
  });
});

describe("shortSeed", () => {
  it("shortens the ids in a trace seed", () => {
    const tx = "fc78327d4e46dac01dc313067b1ac7f274cdb3a07ea9f28f6f71473145f1b264";
    expect(shortSeed(`${tx}:1`)).toBe("fc78327d…f1b264:1");
    expect(shortSeed(`${tx} → bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq`)).toBe("fc78327d…f1b264 → bc1qar0s…zwf5mdq".replace("zwf5mdq", "wf5mdq"));
  });
});

describe("amounts of any asset (BigInt only)", async () => {
  const { formatUnits, formatUnitsShort, formatAmount, parseUnits, plainUnits, unitsParts } = await import("./format");
  const WEI = 10n ** 18n;

  it("formats wei exactly, from strings that do not fit a JavaScript number", () => {
    expect(formatUnits("1500000000000000000", 18)).toBe("1.50");
    expect(formatUnits(1n, 18)).toBe("0.000000000000000001");
    expect(formatUnits("39950600123456789012", 18)).toBe("39.950600123456789012");
    expect(formatUnits(-(WEI / 4n), 18)).toBe("-0.25");
    expect(formatAmount("250000000000", { symbol: "USDT", decimals: 6 })).toBe("250,000.00 USDT");
  });

  it("groups and keeps huge values exact (spam tokens, u128 max)", () => {
    expect(formatUnits("340282366920938463463374607431768211455", 18)).toBe(
      "340,282,366,920,938,463,463.374607431768211455",
    );
    expect(formatUnits("1000000000000000000000000000000", 18)).toBe("1,000,000,000,000.00");
  });

  it("handles 0 decimals and more than 30", () => {
    expect(formatUnits("12345", 0)).toBe("12,345");
    expect(formatUnits("15", 1)).toBe("1.5");
    expect(formatUnits("10", 1)).toBe("1.0");
    expect(formatUnits(10n ** 30n, 30)).toBe("1.00");
    expect(formatUnits(1n, 36)).toBe(`0.${"0".repeat(35)}1`);
    expect(unitsParts("1200000", 6)).toEqual({ sign: "", whole: "1", decimals: "20", zeros: "0000" });
    expect(unitsParts("7", 0)).toEqual({ sign: "", whole: "7", decimals: "", zeros: "" });
  });

  it("is the same as the BTC helpers at 8 decimals", () => {
    for (const v of [0, 1, 546, 4_976_631, 6_369_998_561, 2_100_000_000_000_000]) {
      expect(formatUnits(v, 8)).toBe(formatBtc(v));
      expect(formatUnitsShort(v, 8)).toBe(formatBtcShort(v));
    }
  });

  it("compacts graph labels: 2 decimals, 4 decimals, then exact or 4 significant digits", () => {
    expect(formatUnitsShort("39950600000000000000", 18)).toBe("39.95");
    expect(formatUnitsShort("123450000000000", 18)).toBe("0.0001");
    expect(formatUnitsShort("123456789", 18)).toBe("0.0000000001235");
    expect(formatUnitsShort("1234", 18)).toBe("0.000000000000001234");
    expect(formatUnitsShort("0", 18)).toBe("0");
    // Up to 8 decimals small amounts stay exact (all digits).
    expect(formatUnitsShort("50", 6)).toBe("0.000050");
    expect(formatUnitsShort("120000000000", 6)).toBe("120,000.00");
    expect(formatUnitsShort("5", 0)).toBe("5");
    expect(formatUnitsShort("9999999", 6)).toBe("10.00");
  });

  it("parses typed amounts for the asset's decimals, never rounding", () => {
    expect(parseUnits("0.5", 18)).toBe(WEI / 2n);
    expect(parseUnits("1,000.25", 6)).toBe(1_000_250_000n);
    expect(parseUnits("0,5", 6)).toBe(500_000n);
    expect(parseUnits(".000001", 6)).toBe(1n);
    expect(parseUnits("1.1234567", 6)).toBeNull();
    expect(parseUnits("5", 0)).toBe(5n);
    expect(parseUnits("5.1", 0)).toBeNull();
    expect(parseUnits("", 6)).toBeNull();
    expect(parseUnits("1e5", 6)).toBeNull();
  });

  it("writes plain numbers for data tools", () => {
    expect(plainUnits("1500000", 6)).toBe("1.500000");
    expect(plainUnits("5", 0)).toBe("5");
    expect(plainUnits(-1n, 18)).toBe("-0.000000000000000001");
  });
});

describe("account-chain ids", async () => {
  const { extractId, isAccountTxHash, looksLikeAccountAddress, shortSeed } = await import("./format");
  const H = `0x${"ab".repeat(32)}`;
  it("keeps the 0x of Ethereum hashes in explorer links", () => {
    expect(extractId(`https://etherscan.io/tx/${H}`)).toBe(H);
    expect(extractId(`https://tronscan.org/#/transaction/${"cd".repeat(32)}`)).toBe("cd".repeat(32));
    expect(extractId("https://etherscan.io/address/0xdac17f958d2ee523a2206206994597c13d831ec7")).toBe(
      "0xdac17f958d2ee523a2206206994597c13d831ec7",
    );
  });
  it("tells account addresses and hashes apart", () => {
    expect(looksLikeAccountAddress("0xdac17f958d2ee523a2206206994597c13d831ec7")).toBe(true);
    expect(looksLikeAccountAddress("TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t")).toBe(true);
    expect(looksLikeAccountAddress(H)).toBe(false);
    expect(isAccountTxHash(H)).toBe(true);
    expect(isAccountTxHash("cd".repeat(32))).toBe(true);
    expect(isAccountTxHash("0xdac17f958d2ee523a2206206994597c13d831ec7")).toBe(false);
  });
  it("shortens account seeds and keeps their asset", () => {
    expect(shortSeed(`${H} → 0xdac17f958d2ee523a2206206994597c13d831ec7 (USDT)`)).toBe(
      "0xababab…ababab → 0xdac17f…831ec7 (USDT)",
    );
  });
});
