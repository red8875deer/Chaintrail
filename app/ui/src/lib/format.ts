// Formatting helpers. Amounts are integer base units (satoshis, wei, sun, token units); all
// maths here is integer (BigInt) so nothing is lost to floating-point rounding, whatever the
// asset's decimals (0 to 30 and more). Times are Unix seconds, always shown in UTC.

/** Accepts an amount in base units as number (must be an integer), bigint or decimal string. */
export function toSats(value: number | bigint | string): bigint {
  if (typeof value === "bigint") return value;
  if (typeof value === "number") {
    if (!Number.isInteger(value)) throw new RangeError(`not an integer amount: ${value}`);
    return BigInt(value);
  }
  if (!/^-?\d+$/.test(value)) throw new RangeError(`not an integer amount: ${value}`);
  return BigInt(value);
}

function groupThousands(digits: string): string {
  return digits.replace(/\B(?=(\d{3})+(?!\d))/g, ",");
}

export interface BtcParts {
  sign: "" | "-";
  /** Integer part, grouped with commas. */
  whole: string;
  /** Decimals up to the last significant digit (at least `minDecimals`). */
  decimals: string;
  /** Trailing zeros that complete the 8 decimals (shown faint in the UI). */
  zeros: string;
}

/** Base units of any asset: number (an integer), bigint or decimal string ("1500…000"). */
export const toUnits = toSats;

/** Parts of an amount of an asset with `decimals` decimals (see `BtcParts`). */
export type UnitParts = BtcParts;

/**
 * Split an amount in base units into display parts for an asset with `decimals` decimals:
 * the integer part grouped, the decimals up to the last significant digit (at least
 * `minDecimals`, never more than the asset has) and the trailing zeros that complete them.
 * Exact for any size and any number of decimals.
 */
export function unitsParts(value: number | bigint | string, decimals: number, minDecimals = 2): UnitParts {
  if (!Number.isInteger(decimals) || decimals < 0) throw new RangeError(`bad decimals: ${decimals}`);
  const units = toUnits(value);
  const sign = units < 0n ? "-" : "";
  const abs = units < 0n ? -units : units;
  const one = 10n ** BigInt(decimals);
  const whole = groupThousands((abs / one).toString());
  const frac = decimals > 0 ? (abs % one).toString().padStart(decimals, "0") : "";
  let end = frac.length;
  const keep = Math.min(minDecimals, decimals);
  while (end > keep && frac[end - 1] === "0") end--;
  return { sign, whole, decimals: frac.slice(0, end), zeros: frac.slice(end) };
}

/**
 * Base units → decimal string with every significant decimal, trailing zeros trimmed (keeping
 * `minDecimals`). `formatUnits("1500000000000000000", 18)` → "1.50"; 1 wei → "0.000000000000000001".
 */
export function formatUnits(value: number | bigint | string, decimals: number, minDecimals = 2): string {
  const p = unitsParts(value, decimals, minDecimals);
  return `${p.sign}${p.whole}${p.decimals ? "." + p.decimals : ""}`;
}

/** An amount with its symbol: "250,000.00 USDT". */
export function formatAmount(value: number | bigint | string, asset: { symbol: string; decimals: number }): string {
  return `${formatUnits(value, asset.decimals)} ${asset.symbol}`;
}

/**
 * Compact amount for graph labels: 2 decimals at ≥ 1, 4 at ≥ 0.0001, smaller amounts exact
 * for assets with up to 8 decimals (all digits, like sats) and to 4 significant digits for
 * assets with more (wei). Rounds half up with integers only.
 */
export function formatUnitsShort(value: number | bigint | string, decimals: number): string {
  const units = toUnits(value);
  const abs = units < 0n ? -units : units;
  const sign = units < 0n ? "-" : "";
  if (abs === 0n && decimals > 8) return "0";
  const one = 10n ** BigInt(decimals);
  let shown: number;
  if (abs >= one) shown = Math.min(2, decimals);
  else if (decimals >= 4 && abs >= 10n ** BigInt(decimals - 4)) shown = 4;
  else if (decimals <= 8) shown = decimals;
  else shown = Math.min(decimals, decimals - abs.toString().length + 4);
  const unit = 10n ** BigInt(decimals - shown);
  const rounded = ((abs + unit / 2n) / unit) * unit;
  const whole = groupThousands((rounded / one).toString());
  const frac = decimals > 0 ? (rounded % one).toString().padStart(decimals, "0").slice(0, shown) : "";
  return `${sign}${whole}${frac ? "." + frac : ""}`;
}

/** Base units as a plain number for data tools: every decimal, no digit grouping. */
export function plainUnits(value: number | bigint | string, decimals: number): string {
  const v = toUnits(value);
  const neg = v < 0n;
  const a = neg ? -v : v;
  const one = 10n ** BigInt(decimals);
  const frac = decimals > 0 ? `.${(a % one).toString().padStart(decimals, "0")}` : "";
  return `${neg ? "-" : ""}${a / one}${frac}`;
}

/**
 * Parse an amount typed by a person ("0.5", "1,000.25", ".001", "0,5") into base units of an
 * asset with `decimals` decimals. Returns null if it is not a non-negative number with at most
 * that many decimals (never rounded).
 */
export function parseUnits(input: string, decimals: number): bigint | null {
  let s = input.trim().replace(/\s/g, "");
  // Commas: thousands separators ("1,000.5", "12,345") or a decimal comma ("0,5").
  // Anything else with a comma is ambiguous and rejected rather than guessed.
  if (s.includes(",")) {
    if (/^[1-9]\d{0,2}(,\d{3})+(\.\d*)?$/.test(s)) s = s.replace(/,/g, "");
    else if (decimals > 0 && !s.includes(".") && new RegExp(`^\\d+,\\d{1,${decimals}}$`).test(s)) s = s.replace(",", ".");
    else return null;
  }
  const m = new RegExp(`^(\\d*)(?:\\.(\\d{0,${decimals}}))?$`).exec(s);
  if (!m || (m[1] === "" && (m[2] ?? "") === "")) return null;
  const whole = BigInt(m[1] || "0");
  const frac = decimals > 0 ? BigInt((m[2] ?? "").padEnd(decimals, "0") || "0") : 0n;
  return whole * 10n ** BigInt(decimals) + frac;
}

/** Split an amount into display parts. `75.00000000` → whole 75, decimals "00", zeros "000000". */
export function btcParts(value: number | bigint | string, minDecimals = 2): BtcParts {
  return unitsParts(value, 8, minDecimals);
}

/**
 * Sats → BTC string with up to 8 decimals, trailing zeros trimmed (keeping `minDecimals`).
 * 7499998307 → "74.99998307", 100000000 → "1.00", 1 → "0.00000001".
 */
export function formatBtc(value: number | bigint | string, minDecimals = 2): string {
  return formatUnits(value, 8, minDecimals);
}

/** Same as `formatBtc` but with an explicit sign for non-zero amounts ("+0.5", "-1.2"). */
export function formatBtcSigned(value: number | bigint | string): string {
  const s = toSats(value);
  const text = formatBtc(s);
  return s > 0n ? `+${text}` : text;
}

/**
 * Parse a BTC amount typed by a person ("0.5", "1,000.25", ".001") into sats.
 * Returns null if it is not a non-negative number with at most 8 decimals.
 */
export function parseBtc(input: string): bigint | null {
  return parseUnits(input, 8);
}

/** Share of `part` in `total` in basis points (1/100 of a percent), rounded half up. */
export function shareBasisPoints(part: number | bigint, total: number | bigint): bigint {
  const p = toSats(part);
  const t = toSats(total);
  if (t <= 0n) return 0n;
  return (p * 20_000n + t) / (2n * t);
}

/**
 * Share as a percentage string with two decimals, from integers only.
 * 5828827793 of 7499998307 → "77.72%". Non-zero shares under 0.005% → "<0.01%"; shares
 * under 100% that would round to it → ">99.99%".
 */
export function formatShare(part: number | bigint, total: number | bigint): string {
  const t = toSats(total);
  if (t <= 0n) return "–";
  const p = toSats(part);
  const bp = shareBasisPoints(p, t);
  if (bp === 0n && p > 0n) return "<0.01%";
  // Never round a part up to the whole: 23,605.965105 of 23,605.985034 is not "100.00%".
  if (bp >= 10_000n && p < t) return ">99.99%";
  const whole = bp / 100n;
  const frac = (bp % 100n).toString().padStart(2, "0");
  return `${whole}.${frac}%`;
}

/** Group an integer with commas: 48581 → "48,581". */
export function formatInt(n: number | bigint): string {
  const s = typeof n === "bigint" ? n.toString() : Math.trunc(n).toString();
  return s.startsWith("-") ? "-" + groupThousands(s.slice(1)) : groupThousands(s);
}

function pad2(n: number): string {
  return n.toString().padStart(2, "0");
}

/** Unix seconds → "2021-05-08 18:21 UTC". */
export function formatUtc(seconds: number | null | undefined, fallback = "–"): string {
  if (seconds === null || seconds === undefined) return fallback;
  const d = new Date(seconds * 1000);
  return (
    `${d.getUTCFullYear()}-${pad2(d.getUTCMonth() + 1)}-${pad2(d.getUTCDate())} ` +
    `${pad2(d.getUTCHours())}:${pad2(d.getUTCMinutes())} UTC`
  );
}

/** Unix seconds → "2021-05-08" (UTC). */
export function formatUtcDate(seconds: number | null | undefined, fallback = "–"): string {
  if (seconds === null || seconds === undefined) return fallback;
  const d = new Date(seconds * 1000);
  return `${d.getUTCFullYear()}-${pad2(d.getUTCMonth() + 1)}-${pad2(d.getUTCDate())}`;
}

/** Shorten a long id: "fc78327d…f1b264". Short ids are returned unchanged. */
export function shortId(id: string, head = 8, tail = 6): string {
  if (id.length <= head + tail + 2) return id;
  return `${id.slice(0, head)}…${id.slice(-tail)}`;
}

/** Text that looks like an Ethereum (0x + 40 hex) or Tron (T + 33 base58) address. */
export function looksLikeAccountAddress(text: string): boolean {
  const t = text.trim();
  return /^0[xX][0-9a-fA-F]{40}$/.test(t) || /^T[1-9A-HJ-NP-Za-km-z]{33}$/.test(t);
}

/** A transaction hash for an account chain: Ethereum 0x + 64 hex, Tron 64 hex (0x allowed). */
export function isAccountTxHash(text: string): boolean {
  return /^(0[xX])?[0-9a-fA-F]{64}$/.test(text.trim());
}

/** Text that looks like a Bitcoin address (and is not a 64-character transaction id). */
export function looksLikeAddress(text: string): boolean {
  const t = text.trim();
  if (/^[0-9a-fA-F]{64}$/.test(t)) return false;
  return /^(bc1|tb1|bcrt1)[02-9ac-hj-np-z]{8,87}$/i.test(t) || /^[123mn][1-9A-HJ-NP-Za-km-z]{25,34}$/.test(t);
}

/** A trace seed ("txid", "txid:vout", "txid → address", account chains "hash → address
 * (USDT)") with its ids shortened. */
export function shortSeed(seed: string): string {
  const m = /^(.*?)( \([^()]*\))?$/.exec(seed);
  const body = m?.[1] ?? seed;
  const asset = m?.[2] ?? "";
  return (
    body
      .split(" → ")
      .map((part) => {
        const [id, vout] = part.split(":");
        return shortId(id ?? "") + (vout !== undefined ? `:${vout}` : "");
      })
      .join(" → ") + asset
  );
}

/** Elapsed milliseconds → "0:07", "1:05". */
export function formatElapsed(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  return `${Math.floor(s / 60)}:${pad2(s % 60)}`;
}

/** Quote a value for CSV (RFC 4180). */
export function csvCell(v: string | number | bigint | null | undefined): string {
  if (v === null || v === undefined) return "";
  let s = String(v);
  // Text starting like a formula (=, +, -, @) would run in a spreadsheet: label data comes
  // from third parties, so it is made plain text.
  if (typeof v === "string" && /^[=+\-@\t\r]/.test(s)) s = `'${s}`;
  return /[",\n\r]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
}

/**
 * Compact BTC for graph labels: 2 decimals at ≥ 1 BTC, 4 at ≥ 0.0001 BTC, otherwise every
 * significant digit. Rounds half up with integers only. 6369998561 → "63.70".
 */
export function formatBtcShort(value: number | bigint | string): string {
  // Small amounts keep all 8 decimals (exact sats), so "0.00000540" and "0.00000546" align.
  return formatUnitsShort(value, 8);
}

/** A transaction id or address inside pasted text, e.g. an explorer link
 * ("https://mempool.space/tx/<txid>", ".../address/<addr>"). Plain ids pass through. */
export function extractId(input: string): string {
  const s = input.trim();
  // Ethereum hashes keep their 0x (etherscan.io/tx/0x…); Bitcoin and Tron ids have none.
  const tx = /(?:^|[^0-9a-zA-Z])((?:0[xX])?[0-9a-fA-F]{64})(?:$|[^0-9a-fA-F])/.exec(s);
  if (tx) return tx[1]!;
  const addr = /\/address\/([A-Za-z0-9]{25,90})/.exec(s);
  if (addr) return addr[1]!;
  return s;
}
