// The UI contract. Mirrors crates/ct-service/src/views.rs and the serde shapes of
// ct-core / ct-trace types exactly. Bitcoin amounts are base units (sats) as numbers;
// Ethereum and Tron amounts are base units as decimal strings (`Units`). Times are Unix
// seconds. Change this file only together with the Rust side.

export type Chain = "bitcoin" | "ethereum" | "tron";
export type Confidence = "low" | "medium" | "high" | "certain";
export type Direction = "forward" | "backward";
export type EntityCategory =
  | "exchange"
  /** A token's issuer (e.g. the USDT contract owner, where redeemed tokens end). */
  | "token_issuer"
  | "mixer"
  | "bridge"
  | "dex"
  | "defi"
  | "swap_service"
  | "payment_processor"
  | "wallet_service"
  | "mining_pool"
  | "gambling"
  | "darknet"
  | "scam"
  | "ransomware"
  | "hack"
  | "terrorist_financing"
  | "sanctioned"
  | "individual"
  | "unknown_service";

/** A validated address as serialised by ct-core. */
export interface Address {
  chain: Chain;
  value: string;
}

/** How we know something (ADR-0005). Never show an inference or attribution as a fact. */
export type Claim =
  | { kind: "fact" }
  | { kind: "inference"; heuristic: string; confidence: Confidence; evidence: string[] }
  | {
      kind: "attribution";
      source: string;
      confidence: Confidence;
      as_of: string | null;
      url?: string;
    };

export interface BlockRef {
  height: number;
  hash: string;
  time: number;
}

/** Errors come back with a kind (for styling) and a plain-language message. */
export interface ServiceError {
  /** `conflict`: changed in another window since it was opened; nothing was written. */
  kind: "invalid_input" | "not_found" | "unavailable" | "cancelled" | "conflict" | "internal";
  message: string;
}

// ---- status / resolve -----------------------------------------------------------------

export interface SourceView {
  chain: Chain;
  name: string;
}

export interface StatusView {
  version: string;
  /** The Bitcoin data source. */
  provider: string;
  /** The data source of each account chain served (Ethereum, Tron). */
  account_sources?: SourceView[];
  cache: string | null;
  labelled_addresses: number;
  packs: number;
  user_labels_dir: string | null;
  /** Problems found at startup that the app worked around (damaged cache or label file). */
  warnings?: string[];
}

export type ResolveView =
  | { kind: "address"; chain: Chain; address: string; supported: boolean }
  | { kind: "transaction"; txid: string; chain: Chain };

// ---- labels ---------------------------------------------------------------------------

export interface LabelView {
  entity: string;
  category: EntityCategory;
  /** Human-readable category, e.g. "swap service". */
  category_name: string;
  confidence: Confidence;
  pack: string;
  /** Where the label can be checked (URL or reference). */
  source: string;
  as_of: string | null;
  note: string | null;
}

export interface PackView {
  id: string;
  title: string;
  source: string;
  licence: string;
  as_of: string | null;
  labels: number;
  origin: string;
  category: EntityCategory;
  confidence: Confidence;
  /** SHA3-256 of the pack file (absent from older services). */
  digest?: string;
}

export interface AddLabelRequest {
  address: string;
  entity: string;
  category: EntityCategory;
  confidence: Exclude<Confidence, "certain">;
  note?: string | null;
  source?: string | null;
}

export interface OfacUpdateView {
  as_of: string | null;
  addresses: number;
  entries: number;
  unsupported: Record<string, number>;
  reassigned: string[];
  invalid: string[];
  path: string;
}

// ---- address --------------------------------------------------------------------------

export interface AddressSummary {
  address: Address;
  tx_count: number;
  received_outputs: number;
  received: number;
  spent_outputs: number;
  spent: number;
  unconfirmed_tx_count: number;
  unconfirmed_delta: number;
}

export interface TxBrief {
  txid: string;
  height: number | null;
  time: number | null;
  /** Net change for the address, sats (negative = sent). */
  net: number;
  fee: number;
  inputs: number;
  outputs: number;
}

export interface AddressView {
  address: string;
  chain: Chain;
  summary: AddressSummary;
  balance: number;
  labels: LabelView[];
  transactions: TxBrief[];
  more: boolean;
}

// ---- transaction ----------------------------------------------------------------------

export interface ShapeView {
  kind: "simple" | "coinbase" | "coinjoin" | "whirlpool_tx0" | "consolidation" | "batch_payout";
  description: string;
  service_confidence: Confidence | null;
  coinjoin_confidence: Confidence | null;
  evidence: string[];
}

export interface ChangeView {
  output: number;
  confidence: Confidence;
  evidence: string[];
}

export interface InputView {
  address: string | null;
  value: number;
  script_type: string | null;
  prev_txid: string | null;
  prev_vout: number;
  coinbase: boolean;
  label: LabelView | null;
}

export interface OutputView {
  index: number;
  address: string | null;
  value: number;
  script_type: string;
  label: LabelView | null;
  spendable: boolean;
  spent: boolean;
  spent_by: string | null;
  spent_height: number | null;
}

export interface TxView {
  txid: string;
  block: BlockRef | null;
  fee: number;
  vsize: number;
  total_in: number;
  total_out: number;
  shape: ShapeView;
  change: ChangeView | null;
  peel: boolean;
  inputs: InputView[];
  outputs: OutputView[];
}

// ---- trace ----------------------------------------------------------------------------

export interface TraceRequest {
  txid: string;
  vout?: number | null;
  to?: string | null;
  direction: Direction;
  max_hops?: number | null;
  max_txs?: number | null;
  min_sats?: number | null;
  check_addresses?: boolean | null;
  /** Continue an earlier trace: follow only this many sats of the seed (its share). */
  share_sats?: number | null;
  /** Continue an earlier trace whose funds were mixed in this transaction. */
  mixed_in?: string | null;
  /** Continue an earlier trace: that trace's seed, recorded in the settings. */
  continued_from?: string | null;
  /** Trace as the chain stood at this block (a saved trace re-run at its recorded tip). */
  as_of_height?: number | null;
}

export type StopReason =
  | { reason: "hop_limit" }
  | { reason: "budget" }
  | { reason: "error"; detail: string }
  | { reason: "stopped" };

export type LeadKind =
  | { kind: "endpoint" }
  | { kind: "at_rest" }
  | { kind: "mined" }
  /** Account chains, forward: sent to the zero address (destroyed). */
  | { kind: "burned" }
  | { kind: "unexplored"; stop: StopReason };

export interface Lead {
  kind: LeadKind;
  title: string;
  category: EntityCategory | null;
  address: Address | null;
  /** Traced address next to the lead on the path. */
  via: Address | null;
  txid: string | null;
  /** Output of `txid` holding the funds when the lead is one coin (at rest, not followed). */
  vout?: number | null;
  /** Transaction where the traced funds on the way here were first mixed with other funds:
   * from there on amounts are a pro-rata share (an allocation, not an on-chain fact). */
  mixed_in?: string | null;
  amount: number;
  first_time: number | null;
  hops: number;
  confidence: Confidence;
  claim: Claim;
  /** Txids from the seed to the lead. */
  path: string[];
}

export type FlowRole =
  | { role: "change"; confidence: Confidence }
  | { role: "payment" }
  | { role: "source" };

export interface Flow {
  txid: string;
  hop: number;
  time: number | null;
  from: Address | null;
  to: Address | null;
  /** Coins (txid:vout) the funds moved from and to; links outputs without an address. A bare
   * txid stands for a whole transaction (e.g. funds entering a CoinJoin). */
  from_coin: string | null;
  to_coin: string | null;
  amount: number;
  role: FlowRole;
  peel: boolean;
  note: string | null;
  /** Transaction where the traced funds on this transfer were first mixed with others. */
  mixed_in?: string | null;
}

export interface LabelSeen {
  address: Address;
  entity: string;
  category: EntityCategory;
  claim: Claim;
}

export interface TraceStats {
  txs_examined: number;
  addresses_checked: number;
  fees: number;
  below_threshold: number;
  peel_steps: number;
  /** Peel-chain steps fetched outside the transaction budget (in txs_examined). */
  chain_txs?: number;
  budget_exhausted: boolean;
  /** Address checks that failed (those branches are "not followed: data error"). */
  address_checks_failed?: number;
  /** Address checks skipped because their budget was used up. */
  address_checks_skipped?: number;
}

export interface TraceConfig {
  direction: Direction;
  max_hops: number;
  max_txs: number;
  min_amount: number | null;
  check_addresses: boolean;
  stop_confidence: Confidence;
  /** Continuing an earlier trace: only this many sats of the seed are followed. */
  seed_share?: number | null;
  /** Continuing an earlier trace whose funds were mixed in this transaction. */
  mixed_in?: string | null;
  /** Continuing an earlier trace: that trace's seed (for the record only). */
  continued_from?: string | null;
  /** Traced as the chain stood at this block: later spends were ignored. */
  as_of_height?: number | null;
}

/** One output of the seed transaction included in the trace. */
export interface SeedOutput {
  txid: string;
  vout: number;
  address: Address | null;
  /** On-chain value (sats). */
  amount: number;
  time: number | null;
  /** The traced part of it (less when continuing with a share; 0 in old recordings). */
  traced?: number;
}

export interface TraceReport {
  direction: Direction;
  seed: string;
  seed_amount: number;
  /** The outputs the trace started from (forward) or whose funding it traced (backward). */
  seed_outputs: SeedOutput[];
  allocation: string;
  min_amount: number;
  config: TraceConfig;
  /** Largest first. leads + stats.fees + stats.below_threshold = seed_amount. */
  leads: Lead[];
  flows: Flow[];
  labels_seen: LabelSeen[];
  stats: TraceStats;
  /** The largest branches under the minimum, with their coins (at most 50). */
  small_branches?: SmallBranch[];
}

/** A branch under the minimum, not followed. Forward: the coin txid:vout. Backward: the
 * output of txid whose funding was not followed further back. */
export interface SmallBranch {
  txid: string;
  vout: number | null;
  address: Address | null;
  amount: number;
  hop: number;
  mixed_in: string | null;
}

export type NodeKind = "address" | "transaction" | "no_address";

export interface NodeLead {
  /** Index into TraceReport.leads (the main lead here: an endpoint, else the largest). */
  index: number;
  kind: LeadKind;
  title: string;
  /** Total of every lead at this node. */
  amount: number;
  confidence: Confidence;
  /** Other leads that end at the same node (the same address reached more than once). */
  others: number[];
}

export interface GraphNode {
  id: string;
  kind: NodeKind;
  address: string | null;
  txid: string | null;
  label: string;
  seed: boolean;
  hop: number;
  entity: string | null;
  category: EntityCategory | null;
  confidence: Confidence | null;
  lead: NodeLead | null;
  amount_in: number;
  amount_out: number;
}

export interface GraphEdge {
  id: string;
  source: string;
  target: string;
  txid: string;
  hop: number;
  time: number | null;
  amount: number;
  role: FlowRole;
  peel: boolean;
  note: string | null;
}

export interface GraphView {
  nodes: GraphNode[];
  edges: GraphEdge[];
}

export interface TraceView {
  report: TraceReport;
  graph: GraphView;
  /** When the trace was run (unix seconds; absent in old recordings). */
  generated_at?: number;
  /** What the trace was made with (absent in old recordings and saved traces). */
  data?: TraceData | null;
}

/** What a trace was made with, so it can be checked and repeated (views.rs `TraceData`). */
export interface TraceData {
  app_version: string;
  chain: Chain;
  /** The traced chain's data source (with its fallbacks). */
  source: string;
  /** The chain tip when the trace finished: nothing it read is in a later block. */
  tip_height: number | null;
  /** Data came through the local cache (spend status can be up to its lifetime older). */
  cached: boolean;
  labels: LabelData;
  /** Run as the chain stood at this block: later transactions were ignored (address activity
   * counts and contract checks are still today's). */
  as_of_height?: number | null;
}

export interface LabelData {
  /** SHA3-256 over every pack's id and digest: one value for all the label data. */
  digest: string;
  labelled_addresses: number;
  packs: PackRef[];
}

/** One label pack as a trace used it. */
export interface PackRef {
  id: string;
  title: string;
  as_of: string | null;
  labels: number;
  origin: "built-in" | "user" | "extra";
  /** File name only (never its folder); a built-in pack's file in data/labels. */
  file: string | null;
  /** SHA3-256 of the pack file. */
  digest: string;
}

/** Progress of a running trace (desktop "trace_progress" events; `trace_progress` command
 * in the browser). */
export interface TraceProgress {
  /** Desktop events: the trace they belong to. */
  id?: string | null;
  txs_examined: number;
  pending: number;
  leads: number;
}

// ---- commands -------------------------------------------------------------------------

/** Every command: name → [request, response]. Same names over Tauri and HTTP. */
export interface Commands {
  status: [Record<string, never>, StatusView];
  resolve: [{ query: string }, ResolveView];
  btc_address: [{ address: string; pages?: number }, AddressView];
  btc_tx: [{ txid: string }, TxView];
  btc_trace: [TraceRequest, TraceView];
  label_lookup: [{ address: string }, LabelView[]];
  label_packs: [Record<string, never>, PackView[]];
  label_add: [AddLabelRequest, LabelView[]];
  update_ofac: [Record<string, never>, OfacUpdateView];
  account_tx: [AccountTxRequest, AccountTxView];
  account_trace: [AccountTraceRequest, AccountTraceView];
  account_address: [AccountAddressRequest, AccountAddressView];
  case_list: [Record<string, never>, CaseListView];
  case_create: [{ title: string; notes?: string | null }, CaseFile];
  case_get: [{ id: string }, CaseFile];
  case_update: [CaseUpdateRequest, CaseFile];
  case_delete: [{ id: string }, null];
  case_add_trace: [CaseAddTraceRequest, CaseFile];
  case_trace: [{ id: string; trace: string }, CaseTraceView];
  case_update_trace: [CaseUpdateTraceRequest, CaseFile];
  case_remove_trace: [{ id: string; trace: string }, CaseFile];
  case_annotate: [CaseAnnotateRequest, CaseFile];
  case_export: [{ id: string }, CaseExport];
  case_import: [{ bundle: unknown }, CaseFile];
}

// ---- case files (crates/ct-service/src/cases.rs, ADR-0013) ----------------------------

/** Which trace engine made a saved trace. */
export type TraceKind = "bitcoin" | "account";

/** A case without its traces' contents (`case.json`). */
export interface CaseFile {
  format: string;
  version: number;
  id: string;
  title: string;
  notes: string;
  created_at: number;
  updated_at: number;
  next_trace: number;
  traces: CaseTraceEntry[];
  annotations: Annotation[];
}

/** A saved trace as the case lists it. */
export interface CaseTraceEntry {
  id: string;
  kind: TraceKind;
  title: string;
  note: string;
  /** When it was saved into the case; the trace ran at `generated_at`. */
  saved_at: number;
  chain: Chain;
  direction: Direction;
  seed: string;
  /** Base units of `symbol` (decimal string). */
  seed_amount: Units;
  symbol: string;
  decimals: number;
  leads: number;
  endpoints: number;
  /** Stopped early, or branches lost to data errors. */
  partial: boolean;
  generated_at: number;
  tip_height: number | null;
  label_digest: string | null;
  app_version: string | null;
  continued_from: string | null;
  /** The request that made it, to run it again. */
  request: TraceRequest | AccountTraceRequest;
}

export type AnnotationTarget = "address" | "transaction";

/** The investigator's own note on an address or transaction: never a label. */
export interface Annotation {
  chain: Chain;
  target: AnnotationTarget;
  /** As trace reports write it. */
  item: string;
  note: string;
  updated_at: number;
}

export interface CaseSummary {
  id: string;
  title: string;
  created_at: number;
  updated_at: number;
  traces: number;
  annotations: number;
}

export interface CaseListView {
  /** Most recently changed first. */
  cases: CaseSummary[];
  /** Case folders that could not be read. */
  problems: string[];
  folder: string;
}

export interface CaseUpdateRequest {
  id: string;
  title?: string | null;
  notes?: string | null;
  /** The notes the editor started from: refused (`conflict`) if the stored notes differ. */
  previous_notes?: string | null;
}

export interface CaseAddTraceRequest {
  id: string;
  kind: TraceKind;
  request: TraceRequest | AccountTraceRequest;
  view: TraceView | AccountTraceView;
  view_state?: unknown;
  title?: string | null;
  note?: string | null;
}

export interface CaseUpdateTraceRequest {
  id: string;
  trace: string;
  title?: string | null;
  note?: string | null;
  previous_note?: string | null;
  view_state?: unknown;
}

export interface CaseAnnotateRequest {
  id: string;
  chain: Chain;
  target: AnnotationTarget;
  item: string;
  /** Empty removes the note. */
  note: string;
  /** The note the editor started from ("" for a new one). */
  previous?: string | null;
}

/** A saved trace with the case's entry for it. */
export interface CaseTraceView {
  case_id: string;
  case_title: string;
  entry: CaseTraceEntry;
  request: TraceRequest | AccountTraceRequest;
  view: TraceView | AccountTraceView;
  view_state: unknown;
}

/** One case in a single file. */
export interface CaseExport {
  format: string;
  version: number;
  exported_at: number;
  app_version: string;
  case: CaseFile;
  traces: unknown[];
}

// ---- Ethereum and Tron (account chains, ADR-0012) -------------------------------------
//
// Every amount is a whole number of base units of its asset (wei, sun, token units) written
// as a decimal string: wei do not fit a JavaScript number. Format with the BigInt helpers in
// lib/format.ts (`formatUnits`), never with Number arithmetic.

/** Base units of an asset as a decimal string, e.g. "1500000000000000000" (1.5 ETH). */
export type Units = string;

export type AccountChain = Exclude<Chain, "bitcoin">;

/** How the traced part of each payment from a mixed address is chosen (TRACING.md §5). */
export type AllocationRule = "pro_rata" | "fifo" | "lifo" | "libr" | "poison";

export type TransferKind = "native" | "internal" | "token";

/** An asset as the UI shows it (views.rs `AssetView`). */
export interface AssetView {
  symbol: string;
  decimals: number;
  /** Token contract; null for the native coin. */
  contract: string | null;
}

/** An asset as serialised by ct-core (`Asset`): inside trace reports and graphs. */
export interface Asset {
  chain: Chain;
  symbol: string;
  decimals: number;
  contract: Address | null;
}

export interface AccountTxRequest {
  chain: AccountChain;
  hash: string;
}

export interface TransferView {
  /** Position in the transaction. */
  index: number;
  kind: TransferKind;
  from: string;
  to: string;
  from_label: LabelView | null;
  to_label: LabelView | null;
  asset: AssetView;
  amount: Units;
}

export interface AccountTxView {
  chain: AccountChain;
  hash: string;
  block: BlockRef | null;
  success: boolean;
  from: string;
  /** null for a contract creation. */
  to: string | null;
  from_label: LabelView | null;
  to_label: LabelView | null;
  /** Fee in the native coin's base units. */
  fee: Units;
  fee_asset: AssetView;
  method: string | null;
  transfers: TransferView[];
}

export interface AccountTraceRequest {
  chain: AccountChain;
  hash: string;
  /** The recipient whose funds are followed (forward) or traced back (backward). */
  to: string;
  /** Token contract; null or empty for the native coin. */
  token?: string | null;
  direction: Direction;
  max_hops?: number | null;
  /** Most addresses whose history is read. */
  max_addresses?: number | null;
  /** Most movements read of one address's history. */
  max_history?: number | null;
  /** Minimum branch in base units of the seed asset. */
  min_units?: Units | null;
  rule?: AllocationRule | null;
  check_addresses?: boolean | null;
  /** Continue an earlier trace: follow only this much (base units). */
  share_units?: Units | null;
  mixed_in?: string | null;
  continued_from?: string | null;
  /** Trace as the chain stood at this block (a saved trace re-run at its recorded tip). */
  as_of_height?: number | null;
}

export interface AccountTraceConfig {
  direction: Direction;
  max_hops: number;
  max_addresses: number;
  max_history: number;
  min_amount: Units | null;
  rule: AllocationRule;
  check_addresses: boolean;
  stop_confidence: Confidence;
  seed_share: Units | null;
  mixed_in: string | null;
  continued_from: string | null;
  /** Traced as the chain stood at this block: later movements were ignored. */
  as_of_height?: number | null;
}

export interface AccountLead {
  kind: LeadKind;
  title: string;
  category: EntityCategory | null;
  address: Address | null;
  /** The traced address next to this lead on the path. */
  via: Address | null;
  /** The transfer's transaction that reached the lead (on its first route). */
  tx_hash: string | null;
  asset: Asset;
  /** Traced amount in base units of `asset`. */
  amount: Units;
  /** How much of the seed amount this lead stands for (seed-asset units); equal to
   * `amount` unless the funds were swapped on the way. */
  seed_equivalent: Units;
  /** How much of `amount` is traced funds whatever the allocation rule (the rule-independent
   * lower bound, TRACING.md §5): equal to `amount` when the funds were never mixed or mixed
   * only with funds too small to replace them (dust); "0" after a swap. Missing in reports
   * from before it existed. */
  certain?: Units;
  first_time: number | null;
  hops: number;
  confidence: Confidence;
  claim: Claim;
  path: string[];
  /** Transaction where the traced funds were first mixed with other funds (or swapped):
   * from there on amounts are allocations under the trace's rule. */
  mixed_in: string | null;
}

export type AccountFlowRole = { role: "payment" } | { role: "swap" } | { role: "source" };

export interface AccountFlow {
  tx_hash: string;
  hop: number;
  time: number | null;
  from: Address;
  to: Address;
  asset: Asset;
  /** Traced part of the transfer (base units of `asset`). */
  amount: Units;
  /** The whole transfer as on chain. */
  transfer_amount: Units;
  seed_equivalent: Units;
  /** Part of `amount` that is traced funds whatever the rule (see `AccountLead.certain`). */
  certain?: Units;
  role: AccountFlowRole;
  note: string | null;
  mixed_in: string | null;
  /** Both sides of a swap: the contract that swapped. */
  swap?: SwapVia | null;
}

export interface SwapVia {
  contract: Address;
  /** Its label, or its verified contract name, when known. */
  name: string | null;
}

export interface AccountTraceStats {
  /** Address histories read. */
  histories: number;
  /** History pages and transactions fetched. */
  requests: number;
  addresses_checked: number;
  /** Traced value paid as transaction fees (seed-asset units). */
  fees: Units;
  /** Traced value in branches below the minimum (seed-asset units). */
  below_threshold: Units;
  /** Credits the outflows needed that the histories did not show (counted as untraced). */
  shortfalls: number;
  /** Replay corrections that could not be taken back (seed-asset units). */
  over_allocated: Units;
  budget_exhausted: boolean;
  swaps: number;
}

export interface AccountSmallBranch {
  tx_hash: string;
  /** Sender and recipient of the transfer in both directions (backward, `from` is the
   * source the branch would continue to). */
  from: Address;
  to: Address;
  asset: Asset;
  /** Traced share, in `asset`. */
  amount: Units;
  /** The same share in the seed asset. */
  seed_equivalent: Units;
  hop: number;
  /** Set when the share is an allocation. */
  mixed_in: string | null;
}

export interface AccountTraceReport {
  chain: AccountChain;
  direction: Direction;
  /** "txhash → address (asset)". */
  seed: string;
  seed_asset: Asset;
  seed_amount: Units;
  /** The seed transfer as on chain (the traced seed_amount is less when continuing a share). */
  seed_tx: string;
  seed_from: Address;
  seed_to: Address;
  seed_time: number | null;
  seed_transfer_amount: Units;
  min_amount: Units;
  config: AccountTraceConfig;
  /** The rule's short name: "pro-rata", "fifo", "lifo", "libr", "poison". */
  allocation: string;
  /** Largest first (by seed equivalent). */
  leads: AccountLead[];
  flows: AccountFlow[];
  labels_seen: LabelSeen[];
  stats: AccountTraceStats;
  small_branches?: AccountSmallBranch[];
}

export interface AccountNodeLead {
  index: number;
  kind: LeadKind;
  title: string;
  confidence: Confidence;
  seed_equivalent: Units;
  others: number[];
}

export interface AccountGraphNode {
  id: string;
  address: string;
  label: string;
  seed: boolean;
  hop: number;
  entity: string | null;
  category: EntityCategory | null;
  confidence: Confidence | null;
  lead: AccountNodeLead | null;
  /** Traced value in and out, as seed-asset equivalents. */
  equiv_in: Units;
  equiv_out: Units;
}

export interface AccountGraphEdge {
  id: string;
  source: string;
  target: string;
  tx_hash: string;
  hop: number;
  time: number | null;
  asset: Asset;
  amount: Units;
  seed_equivalent: Units;
  /** Part of `amount` that is traced funds whatever the rule. */
  certain?: Units;
  role: AccountFlowRole;
  note: string | null;
  mixed_in: string | null;
  swap?: SwapVia | null;
}

export interface AccountGraphView {
  nodes: AccountGraphNode[];
  edges: AccountGraphEdge[];
}

export interface AccountTraceView {
  report: AccountTraceReport;
  graph: AccountGraphView;
  generated_at?: number;
  data?: TraceData | null;
}

export interface AccountAddressRequest {
  chain: AccountChain;
  address: string;
  /** Continue from an earlier page (`next` of the previous view). */
  cursor?: string | null;
}

export interface AccountSummaryView {
  is_contract: boolean;
  /** Name in the verified source code: a fact about the code, not who runs it. */
  contract_name: string | null;
  tx_count: number;
  token_transfer_count: number;
  /** Native balance in base units. */
  balance: Units;
  first_seen: number | null;
  last_seen: number | null;
}

/** One movement of the address, as its activity list shows it. */
export interface AddressTransferView {
  tx_hash: string;
  block_height: number;
  time: number;
  /** For this address; "self" when it paid itself. */
  direction: "in" | "out" | "self";
  counterparty: string;
  counterparty_label: LabelView | null;
  kind: TransferKind;
  asset: AssetView;
  amount: Units;
}

export interface AccountAddressView {
  chain: AccountChain;
  address: string;
  native: AssetView;
  summary: AccountSummaryView;
  labels: LabelView[];
  /** Most recent movements of every asset, newest first. */
  transfers: AddressTransferView[];
  /** Cursor for older movements; null when there are no more. */
  next: string | null;
  /** Current token balances (first page only). Spam tokens are included: flag look-alikes. */
  tokens?: TokenBalanceView[] | null;
  /** Why the token balances could not be listed. */
  tokens_error?: string | null;
}

export interface TokenBalanceView {
  asset: AssetView;
  /** Base units (decimal string). */
  amount: Units;
}
