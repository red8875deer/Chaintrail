# Architecture

## Constraints that shape everything

1. **Standalone desktop app.** One person on one machine. No server to run.
2. **Zero running cost.** Only free data sources. No paid APIs, no cloud database.
3. **Open source.** Every dependency must have a licence compatible with Apache-2.0.
4. **Accuracy over coverage.** A wrong link is worse than a missing one.

These rule out the approach the commercial vendors use (index every chain into a data
warehouse, then cluster the whole chain). Instead ChainTrail **fetches on demand** and
**analyses locally**, caching everything it fetches. See
[ADR-0004](decisions/0004-on-demand-analysis.md).

## Overview

```
 ┌──────────── Desktop app (Tauri 2) ────────────┐   ┌── Browser (chaintrail serve) ──┐
 │ React + TypeScript UI (app/ui)                 │   │ same UI, same commands          │
 │  search · address · transaction · trace graph  │   │ POST /api/<command> on          │
 │  leads panel · labels                          │   │ 127.0.0.1 with a per-run token  │
 └──────────────────────▲─────────────────────────┘   └──────────────▲──────────────────┘
                        │ invoke(<command>, { req })                  │
                        └──────────────────┬──────────────────────────┘
┌──────────────────────────────────────────▼─────────────────────────────────────────────┐
│ ct-service   AppService: one method per UI command, request/response views            │
│ ct-trace     trace engine + graph builder                                              │
│ ct-heuristics  CoinJoin, change, shapes, dormancy, services, clusters                  │
│ ct-labels    label packs + OFAC importer      ct-store  SQLite cache                   │
│ ct-providers chain data adapters (Esplora, …) ct-core   domain model                    │
└─────────────────────────────────────────▲──────────────────────────────────────────────┘
                                          │ HTTPS (free public APIs) or your own node
                             mempool.space · blockstream.info · OFAC list
```

`ct-cli` uses the same crates on the command line. See ADR-0010 for the two front doors.

## Crates

| Crate | Status | Responsibility |
|---|---|---|
| `ct-core` | done (Bitcoin, account chains) | Domain types. No I/O. Everything else depends on it. Account chains: `Transfer` with its `ChainPosition`, `FeePayment`, `AccountSummary`, `AccountTx`, `HistoryPage`. |
| `ct-providers` | Bitcoin, Ethereum (Blockscout), Tron (TronGrid, Tronscan) | One adapter per data source, behind per-chain traits (`BitcoinProvider`, `AccountProvider`: `account`, `history`, `tx`, `recent`, `token_balances`). Converts API JSON into `ct-core` types. TronGrid takes TRC-20 block heights from Tronscan's transfer list. |
| `ct-cli` | `check`, `btc`/`eth`/`tron` `address`, `tx`, `trace`, `labels`, `serve` | Command-line front end. |
| `ct-store` | done (Bitcoin, Ethereum, Tron) | SQLite cache. Data deep enough below the tip when fetched cannot be reorganised away and is reused forever (Bitcoin 6, Ethereum 64, Tron 20 blocks); data nearer the tip expires like other volatile data. |
| `ct-heuristics` | Bitcoin done; account: busy wallets, deposit addresses | Pure functions over `ct-core` types. Each heuristic returns a scored inference with evidence. |
| `ct-trace` | Bitcoin done; account engine (`account/`) done | Bitcoin engine (`btc.rs`) and account engine (`account/`: allocation rules, timeline replay, swaps, report, graph, in-memory provider and record/replay). |
| `ct-labels` | done: pack format, OFAC importer, built-in packs from `data/labels` | The tracing engine (see [TRACING.md](TRACING.md)). |
| `ct-service` | done | `AppService`: every UI command; request/response views (`views.rs`); case files (`cases.rs`, ADR-0013); each trace's record of what it was made with (`TraceData`). |
| `app/src-tauri` | done | Tauri 2 desktop shell; one command per `AppService` method; own Cargo workspace. |
| `app/ui` | done | React + TypeScript + Cytoscape UI; `src/api/types.ts` mirrors `views.rs`; `?mock=1` uses `fixtures/`. Draws a readable display graph built from the report graph (`lib/graph.ts`, ADR-0011). Bitcoin and Ethereum/Tron traces go through one model (`lib/model.ts`: BigInt amounts with their asset and seed equivalent; swaps as their own node) into the same board (`components/TraceBoard.tsx`) and every export: JSON, CSV, PNG and the PDF report of a trace or a whole case (`lib/report.ts`, `lib/pdf.ts`, ADR-0014). Ethereum/Tron fixtures are synthetic for now (`fixtures/synthetic-*.json`). |

## Data model

Two transaction models, one graph.

- **UTXO (Bitcoin):** `UtxoTx` with inputs (spending earlier outputs) and outputs.
  Forward tracing follows *outspends* (which tx spent each output).
- **Account (Ethereum, Tron):** `Transfer` records (native, internal, token) between
  addresses. An address's history of one asset is replayed in chain order with the traced
  inflows marked; each outgoing transfer (and fee) is split into a traced and an untraced
  part under the trace's allocation rule (pro-rata, FIFO, LIFO, LIBR, poison), and the
  traced parts are followed (ADR-0012). Swaps continue in the asset received; every amount
  carries its asset and a seed equivalent so the accounting holds across assets. Reports
  write amounts as decimal strings (wei do not fit a JavaScript number).

Both become **flows** in the trace graph:

```
Flow { from: Node, to: Node, asset, amount, tx, time, claim }
Node = Address | Cluster (inferred same owner) | Entity (labelled service)
```

### Claims: facts, inferences, attributions

Every piece of information carries a `Claim` describing how we know it
([ADR-0005](decisions/0005-claims-model.md)):

| Kind | Example | Confidence |
|---|---|---|
| **Fact** | "tx abc sent 0.5 BTC to bc1q…" | always certain |
| **Inference** | "bc1q… is change, so same owner as the sender" | scored, with evidence |
| **Attribution** | "1Kr6… belongs to Exchange X" | scored, with a source |

The UI draws each kind differently, and nothing is ever upgraded from inference to fact.

## Case files

An investigation is a case: a folder of JSON files in the app's data folder, kept by
`ct-service` (`cases.rs`), never in the disposable cache ([ADR-0013](decisions/0013-case-files.md)).
`case.json` holds the title, notes, a summary of each saved trace and the notes on addresses
and transactions; `traces/t<n>.json` holds each saved trace as the engine returned it. Every
trace records what it was made with (`TraceData`: app version, data source, chain tip when it
finished, and the SHA3-256 of every label pack file), so a saved trace or an export says
exactly which chain data and label data it reflects. A saved trace is never re-run in place:
running it again makes a new trace.

## Amounts

Stored as raw base units (`u128`) plus decimals: satoshis, wei, sun, token units.
`u128` holds every real balance on supported chains; values that overflow come from spam
tokens and are flagged rather than parsed.

## Networking

- One shared HTTP client: per-host rate limits, exponential backoff on 429/5xx,
  respects system proxy and CA settings.
- Every chain has a primary and fallback provider with the same API shape where possible
  (mempool.space ↔ blockstream.info are both Esplora).
- Users can point any adapter at their own node (Esplora/electrs, Ethereum RPC, Tron node)
  for privacy and speed.

## Testing strategy

- **Unit tests** on pure logic (address validation, amount maths, heuristics).
- **Fixture tests:** real API responses saved under `crates/*/tests/fixtures`, so parsing is
  tested offline and deterministically.
- **Live tests** marked `#[ignore]`; run with `cargo test -- --ignored` when online.
- **Golden cases** (Phase 2+): publicly documented traces (court filings, published
  post-mortems). The engine must reproduce their documented flows.
- CI (GitHub Actions, free for public repos): `cargo fmt --check`, `clippy -D warnings`,
  tests.
