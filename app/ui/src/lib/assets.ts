// Assets on account chains: native coins, and the official token contracts the project
// targets (ct-core `Asset::well_known_tokens`). A token's symbol is whatever its contract
// says: anyone can deploy a token called "USDT", so a symbol alone never identifies a token.

import type { AccountChain, Asset, AssetView, Chain } from "../api/types";

export interface KnownToken {
  chain: AccountChain;
  /** Canonical form: Ethereum lowercase hex, Tron base58. */
  contract: string;
  symbol: string;
  decimals: number;
  issuer: string;
}

/** The issuers' official deployments (same list as ct-core). */
export const KNOWN_TOKENS: readonly KnownToken[] = [
  { chain: "ethereum", contract: "0xdac17f958d2ee523a2206206994597c13d831ec7", symbol: "USDT", decimals: 6, issuer: "Tether" },
  { chain: "ethereum", contract: "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48", symbol: "USDC", decimals: 6, issuer: "Circle" },
  { chain: "tron", contract: "TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t", symbol: "USDT", decimals: 6, issuer: "Tether" },
];

export const NATIVE: Record<AccountChain, { symbol: string; decimals: number }> = {
  ethereum: { symbol: "ETH", decimals: 18 },
  tron: { symbol: "TRX", decimals: 6 },
};

export const CHAIN_NAMES: Record<Chain, string> = { bitcoin: "Bitcoin", ethereum: "Ethereum", tron: "Tron" };

function canonical(chain: AccountChain, a: string): string {
  return chain === "ethereum" ? a.trim().toLowerCase() : a.trim();
}

export function knownToken(chain: AccountChain, contract: string | null | undefined): KnownToken | undefined {
  if (!contract) return undefined;
  const c = canonical(chain, contract);
  return KNOWN_TOKENS.find((t) => t.chain === chain && t.contract === c);
}

/**
 * What the UI can say about a token: the official one, or a token that only carries the
 * symbol of a well-known one (a look-alike, as used in address-poisoning scams).
 */
export function tokenStatus(chain: AccountChain, asset: { symbol: string; contract: string | null }): "native" | "official" | "lookalike" | "other" {
  if (!asset.contract) return "native";
  if (knownToken(chain, asset.contract)) return "official";
  const sym = asset.symbol.trim().toUpperCase();
  return KNOWN_TOKENS.some((t) => t.chain === chain && t.symbol === sym) ? "lookalike" : "other";
}

/** A report's asset (contract as an address object) in the UI's flat form. */
export function assetView(a: Asset): AssetView {
  return { symbol: a.symbol, decimals: a.decimals, contract: a.contract?.value ?? null };
}

/** The same asset (native coins have no contract). */
export function sameAsset(a: { contract: string | null }, b: { contract: string | null }): boolean {
  return (a.contract ?? "") === (b.contract ?? "");
}

/** The decimals of an asset when the UI knows them without asking (native coins, known tokens). */
export function knownDecimals(chain: AccountChain, contract: string | null | undefined): number | null {
  if (!contract) return NATIVE[chain].decimals;
  return knownToken(chain, contract)?.decimals ?? null;
}
