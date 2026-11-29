// Plain-language meaning of the API's enums: categories, confidence levels, lead kinds
// and claims. Wording follows docs/TRACING.md: an inference or label is never a fact.

import type { Chain, Claim, Confidence, EntityCategory, FlowRole, LeadKind, NodeKind, StopReason } from "../api/types";

export const CATEGORY_NAMES: Record<EntityCategory, string> = {
  exchange: "Exchange",
  token_issuer: "Token issuer",
  mixer: "Mixer",
  bridge: "Bridge",
  dex: "Decentralised exchange (DEX)",
  defi: "DeFi protocol",
  swap_service: "Swap service",
  payment_processor: "Payment processor",
  wallet_service: "Wallet service",
  mining_pool: "Mining pool",
  gambling: "Gambling",
  darknet: "Darknet market",
  scam: "Scam",
  ransomware: "Ransomware",
  hack: "Hack / theft",
  terrorist_financing: "Terrorist financing",
  sanctioned: "Sanctioned",
  individual: "Individual",
  unknown_service: "Unidentified service",
};

/** Categories in the order the label form lists them. */
export const CATEGORY_ORDER: EntityCategory[] = [
  "exchange",
  "token_issuer",
  "swap_service",
  "mixer",
  "bridge",
  "dex",
  "defi",
  "payment_processor",
  "wallet_service",
  "mining_pool",
  "gambling",
  "darknet",
  "scam",
  "ransomware",
  "hack",
  "terrorist_financing",
  "sanctioned",
  "individual",
  "unknown_service",
];

export const CRIME_CATEGORIES: ReadonlySet<EntityCategory> = new Set([
  "scam",
  "ransomware",
  "hack",
  "darknet",
  "terrorist_financing",
]);

export function categoryName(c: EntityCategory | null | undefined): string {
  return c ? CATEGORY_NAMES[c] : "";
}

// ---- confidence -------------------------------------------------------------------------

export const CONFIDENCE_RANK: Record<Confidence, number> = {
  low: 1,
  medium: 2,
  high: 3,
  certain: 4,
};

export const CONFIDENCE_NAMES: Record<Confidence, string> = {
  certain: "Certain",
  high: "High",
  medium: "Medium",
  low: "Low",
};

/** docs/TRACING.md §6. */
export const CONFIDENCE_MEANING: Record<Confidence, string> = {
  certain: "On-chain fact",
  high: "Deterministic protocol match, or several strong signals agree",
  medium: "One strong signal, or several weak ones agree",
  low: "Weak or single weak signal; never followed automatically",
};

// ---- lead kinds -------------------------------------------------------------------------

export function stopReasonText(stop: StopReason): string {
  switch (stop.reason) {
    case "hop_limit":
      return "hop limit reached";
    case "budget":
      return "transaction budget used up";
    case "error":
      return `data error: ${stop.detail}`;
    case "stopped":
      return "trace stopped by you";
  }
}

export function leadKindName(kind: LeadKind, chain: Chain = "bitcoin"): string {
  switch (kind.kind) {
    case "endpoint":
      return "Endpoint";
    case "at_rest":
      return "Funds at rest";
    case "mined":
      // Account chains: tokens newly issued, or credits a history does not show as transfers.
      return chain === "bitcoin" ? "Newly mined" : "Origin";
    case "burned":
      return "Destroyed (burned)";
    case "unexplored":
      return "Not followed";
  }
}

export function leadKindExplanation(
  kind: LeadKind,
  category?: EntityCategory | null,
  direction: "forward" | "backward" = "forward",
  chain: Chain = "bitcoin",
  title = "",
): string {
  const back = direction === "backward";
  if (chain !== "bitcoin") {
    // Ethereum and Tron: addresses hold balances; nothing is "unspent" and nothing is mined.
    if (kind.kind === "at_rest")
      return "The traced funds are still held by this address (as of the trace): under the allocation rule, none of its later payments carried them.";
    if (kind.kind === "mined")
      return /^Newly issued/.test(title)
        ? "The tokens were issued (minted) in this transfer: this is where they were created. Nothing earlier can be traced."
        : "The address paid out more than its history shows it received: the rest came from credits that are not transfers (rewards, withdrawals, bridge or contract credits). The trace cannot follow them further back.";
    if (kind.kind === "endpoint" && /^Sent to a contract/.test(title))
      return "The funds were sent to a contract. A contract pools many users' funds, so which of its later payments carried them cannot be told; the trace stops here. A verified contract name, if shown, is a fact about the code, not about who runs it.";
    if (kind.kind === "endpoint" && category === "token_issuer")
      return back
        ? "The tokens came from their issuer's wallet (issued or paid out by the issuer). The issuer keeps records of who received them."
        : "The funds reached the token's issuer (for example, tokens redeemed or sent back). The issuer keeps records and can be asked who sent them.";
    if (kind.kind === "endpoint" && /deposit address/.test(title))
      return back
        ? "The funds came from a service's deposit address. The trace stops here."
        : "The funds reached an address that forwards everything it receives to one service wallet: a customer deposit address. The service can be asked who it belongs to.";
  }
  switch (kind.kind) {
    case "endpoint":
      if (category === "mixer")
        return back
          ? "The funds came out of a mixer or CoinJoin, where many people's coins are combined. Tracing further back would be unreliable, so the trace stops here. There is usually no operator to ask for records."
          : "The funds entered a mixer or CoinJoin, where many people's coins are combined. Following them further would be unreliable, so the trace stops here. There is usually no operator to ask for records.";
      if (category === "sanctioned" || category === "terrorist_financing")
        return back
          ? "The funds came from an address on a sanctions list. The trace stops here."
          : "The funds reached an address on a sanctions list. The trace stops here.";
      if (category === "scam" || category === "ransomware" || category === "hack" || category === "darknet")
        return back
          ? "The funds came from an address linked to criminal activity. The trace stops here."
          : "The funds reached an address linked to criminal activity. The trace stops here.";
      return back
        ? "The trace stopped here because the funds came from a known or detected service. A service such as an exchange keeps account records and can be asked who sent this withdrawal."
        : "The trace stopped here because the funds reached a known or detected service. A service such as an exchange keeps account records and can be asked who controls this deposit.";
    case "at_rest":
      return "The funds have not moved since: they are still in this unspent output.";
    case "mined":
      return "The funds were created by mining (a coinbase transaction).";
    case "burned":
      return "The funds were sent to the zero address, which nobody controls: they were destroyed (burned). Tokens are burned when they are redeemed or bridged, so the token's issuer or the bridge may hold records of who burned them.";
    case "unexplored":
      return `The trace did not follow these funds further (${stopReasonText(kind.stop)}). This is a limit of the trace, not an endpoint.`;
  }
}

// ---- flow roles -------------------------------------------------------------------------

export function roleText(role: FlowRole): string {
  switch (role.role) {
    case "payment":
      return "Payment (funds moved to another address)";
    case "source":
      return "Source (funds came from this input)";
    case "change":
      return `Likely change returned to the sender (inferred, ${CONFIDENCE_NAMES[role.confidence].toLowerCase()} confidence)`;
  }
}

// ---- claims -----------------------------------------------------------------------------

const HEURISTIC_NAMES: Record<string, string> = {
  coinjoin: "CoinJoin detection",
  "service.busy_address": "address activity (busy service wallet)",
  "service.busy_wallet": "address activity (busy wallet)",
  "allocation.pro_rata": "pro-rata allocation after the funds were mixed",
  "allocation.pro-rata": "pro-rata allocation after the funds were mixed",
  "allocation.fifo": "FIFO allocation (first in, first out) after the funds were mixed",
  "allocation.lifo": "LIFO allocation (last in, first out) after the funds were mixed",
  "allocation.libr": "LIBR allocation (lowest intermediate balance) after the funds were mixed",
  "allocation.poison": "the Poison rule (an upper bound) after the funds were mixed",
  "account.contract": "a contract check (funds sent to a contract are pooled)",
  "account.deposit_address": "the deposit-address pattern (everything forwarded to one service wallet)",
  "account.unexplained_credit": "the address's history (a credit without a transfer)",
  "service.tx_shape": "transaction shape (service behaviour)",
  "label.same_wallet": "a label on the same wallet",
};

export function heuristicName(h: string): string {
  if (HEURISTIC_NAMES[h]) return HEURISTIC_NAMES[h];
  if (h.startsWith("change.")) return "change detection";
  return h.replace(/[._]/g, " ");
}

export interface ClaimText {
  /** Short badge text: "On-chain fact", "Inferred", "Label". */
  kind: string;
  /** One sentence in plain words. */
  headline: string;
  evidence: string[];
  url: string | null;
  asOf: string | null;
}

export function describeClaim(claim: Claim): ClaimText {
  switch (claim.kind) {
    case "fact":
      return {
        kind: "On-chain fact",
        headline: "Read directly from the blockchain.",
        evidence: [],
        url: null,
        asOf: null,
      };
    case "inference":
      return {
        kind: "Inferred",
        headline: `Inferred by ${heuristicName(claim.heuristic)}, ${CONFIDENCE_NAMES[claim.confidence].toLowerCase()} confidence. Not proof.`,
        evidence: claim.evidence,
        url: null,
        asOf: null,
      };
    case "attribution":
      return {
        kind: "Label",
        headline: `Label from the “${claim.source}” pack, ${CONFIDENCE_NAMES[claim.confidence].toLowerCase()} confidence. A label is a lead, not proof of ownership.`,
        evidence: [],
        url: claim.url ?? null,
        asOf: claim.as_of,
      };
  }
}

export function claimConfidence(claim: Claim): Confidence {
  return claim.kind === "fact" ? "certain" : claim.confidence;
}

// ---- node meaning (graph styling and legend) --------------------------------------------

export type NodeStyleKey =
  | "seed"
  | "sanctioned"
  | "crime"
  | "mixer"
  | "exchange"
  | "mining"
  | "defi"
  | "service"
  | "unidentified"
  | "at_rest"
  | "unexplored"
  | "transaction"
  | "swap"
  | "origin"
  | "address";

export interface NodeStyleInfo {
  name: string;
  description: string;
}

export const NODE_STYLES: Record<NodeStyleKey, NodeStyleInfo> = {
  seed: { name: "Start of the trace", description: "The address or output you traced from" },
  sanctioned: { name: "Sanctioned", description: "On a sanctions list (OFAC SDN)" },
  crime: {
    name: "Crime-related",
    description: "Scam, ransomware, hack, darknet market or terrorist financing",
  },
  mixer: { name: "Mixer / CoinJoin", description: "Funds were mixed with other people's" },
  exchange: { name: "Exchange", description: "Custodial exchange" },
  mining: { name: "Mining", description: "Mining pool or newly mined coins" },
  defi: { name: "DeFi, DEX, bridge or swap", description: "Swap or cross-chain service" },
  service: { name: "Other known service", description: "Payment processor, wallet, gambling, token issuer" },
  unidentified: {
    name: "Unidentified service",
    description: "Detected by behaviour; owner unknown",
  },
  at_rest: { name: "Funds at rest", description: "Unspent: the funds are still here" },
  unexplored: { name: "Not followed", description: "The trace stopped at a limit" },
  transaction: { name: "Transaction", description: "A transaction shown as one point" },
  origin: {
    name: "Origin (issued or credited)",
    description: "Tokens newly issued here, or credits a history does not show as transfers (rewards, withdrawals)",
  },
  swap: {
    name: "Swap",
    description: "Traced value exchanged for another asset (a DEX swap); the trace continues in the asset received",
  },
  address: { name: "Address", description: "Unlabelled address the funds passed through" },
};

export function categoryStyle(c: EntityCategory): NodeStyleKey | null {
  if (c === "sanctioned") return "sanctioned";
  if (CRIME_CATEGORIES.has(c)) return "crime";
  if (c === "mixer") return "mixer";
  if (c === "exchange") return "exchange";
  if (c === "mining_pool") return "mining";
  if (c === "defi" || c === "dex" || c === "bridge" || c === "swap_service") return "defi";
  if (c === "payment_processor" || c === "wallet_service" || c === "gambling" || c === "token_issuer") return "service";
  if (c === "unknown_service") return "unidentified";
  return null; // individual: shown as a plain address with its label text
}

/** What `nodeStyleKey` needs of a graph node (Bitcoin or account model). */
export interface StyledNode {
  /** Account chains have origins (issued or credited funds), not mining. */
  chain?: Chain;
  seed: boolean;
  kind: NodeKind | "swap";
  category: EntityCategory | null;
  lead: { kind: LeadKind } | null;
}

/** How a graph node is drawn. Seed first, then what it is, then what happened there. */
export function nodeStyleKey(n: StyledNode): NodeStyleKey {
  if (n.seed) return "seed";
  if (n.kind === "swap") return "swap";
  if (n.category) {
    const s = categoryStyle(n.category);
    if (s) return s;
  }
  if (n.lead) {
    switch (n.lead.kind.kind) {
      case "at_rest":
        return "at_rest";
      case "unexplored":
        return "unexplored";
      case "mined":
        return n.chain && n.chain !== "bitcoin" ? "origin" : "mining";
      case "burned":
        return "origin";
      case "endpoint":
        break;
    }
  }
  if (n.kind === "transaction") return "transaction";
  return "address";
}
