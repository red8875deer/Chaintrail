# Roadmap

Each phase ends with something usable and must pass its tests before the next starts.
Dates are not committed; quality is.

## Phase 0: Foundations
- [x] Architecture, tracing methodology, data sources, decision records
- [x] Rust workspace, CI (fmt, clippy, tests)
- [x] `ct-core` domain model: chains, addresses (with checksum validation), assets, amounts, claims, UTXO txs
- [x] Bitcoin provider (Esplora: mempool.space / blockstream.info) with fixture tests
- [x] CLI: `btc address`, `btc tx`
- [x] Move to the dedicated GitHub repository

## Phase 1: Bitcoin tracing (CLI)
- [x] `ct-store`: SQLite cache for txs, outspends, address pages (confirmed data kept forever)
- [x] Provider fallback (mempool.space → blockstream.info) and shared rate limiter
- [x] Heuristics: tx shape, CoinJoin detection (Whirlpool, WabiSabi, generic), change detection, peel chains, clustering with evidence
- [x] Forward and backward trace with hop / transaction / value limits, pro-rata allocation
- [x] Behavioural service detection (busy wallets, deposit consolidations, batch payouts) → "likely service"
- [x] Leads output (CLI + JSON) with accounting that always adds up to the traced amount
- [ ] Golden cases from public documents (moved to Phase 2: needs sourced labels)

### Follow-ups found during Phase 1
- [x] Reorg safety: Bitcoin data is cached forever only once 6 blocks deep when fetched (nearer the tip it expires
      like other volatile data; rows from older versions are trusted only if fetched a day after their block)
- [ ] Calibrate heuristic weights against labelled data and publish error rates
- [ ] Change detection: fresh-address and fiat-round-amount signals
- [ ] Let the user "continue through" a detected service or CoinJoin from a lead

## Phase 2: Labels
- [x] Label pack format (TOML) with source, publisher, licence, date and confidence; packs validated in tests
- [x] OFAC SDN importer (`labels update-ofac`), built-in snapshot of 1,027 addresses
- [x] Exchange-published wallet lists: Bitfinex, OKX, Huobi, Binance, KuCoin, Bybit, Deribit, Crypto.com, Checksig (via GraphSense)
- [x] Mixers (ChipMixer, Blender, Sinbad, Wasabi fees, Tornado Cash), darknet markets, ransomware, hacks, scams, mining pools, DeFi contracts
- [x] GraphSense TagPacks import, reviewed pack by pack (`tools/import_graphsense.py`, `data/labels/SOURCES.md`)
- [x] User labels (`labels add`) stored locally; same-id packs replace built-in ones
- [x] Traces name detected services through labels on addresses of the same wallet
- [x] Golden cases: 3 publicly documented traces replayed offline as regression tests (Colonial Pipeline, Silk Road "Individual X", Bitfinex hack)
- [x] Golden-case quotes checked against the original court documents (Colonial and Silk Road verified; Bitfinex document names no addresses)
- [x] Dormancy rule: consolidations of long-dormant coins are not mistaken for service sweeps (found by the Bitfinex golden case)
- [ ] Bridge deposit addresses (needed with Ethereum support, Phase 4): bridge **contracts** are labelled
      (canonical L2 bridges, Wormhole, BTTC, Hop, Synapse, Ronin; Phase 4); Celer, Across, Stargate and
      Allbridge lack a permissively licensed official list (`tools/import_official.py` REJECTED)
- [ ] Fresh exchange proof-of-reserves lists directly from the exchanges (current lists date from 2022)
- [ ] Large packs as optional downloads (BitMEX 336k addresses, sextortion IOCs after licence review)

## Phase 3: Desktop app
- [x] Shared service layer (`ct-service`) and local browser mode (`chaintrail serve`, token-protected)
- [x] Tauri 2 shell with the same commands and live trace progress; Linux .deb verified
- [x] React + TypeScript UI: search, address view, transaction view, labels page
- [x] Interactive graph (Cytoscape, left-to-right by time), meaning shown by shape, colour and border
- [x] Leads panel with share of funds, confidence, basis (fact / inferred / label) and accounting
- [x] Selected lead's path highlighted; details explain every claim in plain words
- [x] Readable large graphs: small flows hidden (adaptive, with notice), branches grouped, chains collapsed, parallel transfers combined, mid-edge arrows, stable layout, readable opening zoom (ADR-0011)
- [x] All-outputs traces start from the traced transaction (exact amount to each output)
- [x] Funds followed through outputs without an address (P2PK): flows record their coins (`from_coin`, `to_coin`)
- [x] Independent audits of the trace part (correctness vs mempool.space, graph, investigator workflow, QA/accessibility) and fixes: perpetrator labels followed, CoinJoin/consolidation rules, backward per-output allocation, per-coin "not followed" leads, symmetric hops, amounts after mixing marked as pro-rata allocations
- [x] Continue a trace with the share it traced (not the whole output); request-ready endpoint details; result summary by category; history/back/reload
- [x] Exports carry provenance (time, app version, data source, label data, settings, path per lead); PNG with header; CSV safe against formulas
- [x] Keyboard use of the graph and leads; contrast; narrow screens; graph browser checks in CI (`npm run e2e`)
- [x] Large graphs (300+ addresses) laid out off the main thread; worst interaction on a 1,663-address trace under 0.5 s
- [x] Fourth audit fixes (cases): mining pool payouts traced back are named as newly mined coins; likely Lightning channel closes (2-of-2 witness script, BOLT 3 markers) make later amounts allocations; continuation percentages say what they are of
- [x] Fourth audit fixes (robustness): failed address checks are "not followed: data error"; the budget limits lookups (address checks have their own budget; heap queue; budget leads grouped past 200); Stop with partial results and live progress in the browser and the desktop app; activity counts cached 7 days; a damaged cache or label pack is worked around and reported; label writes locked and atomic with a backup; failing data sources cooled down, 403 falls back, bad spend lists never cached, inconsistent transactions are data errors; warnings logged (CLI stderr, desktop log file); server security headers and Host check; label text limits
- [x] Fourth audit fixes (engine): a coin reached again after it was followed is no longer split into a "small branch"; change back to the start address is not an endpoint; sanctioned individuals followed through (entities still stop) with sanctions exposure shown; JoinMarket change matched by amount and followed (forward and backward); leads on unconfirmed routes capped at Medium; seed outputs carry their traced share; records requests name the swept-from deposit address; CSV adds the largest transfer and rows for fees and small branches
- [x] Fifth audit fixes (engine and cases): peel-chain steps along the change use neither hops nor the transaction budget (Lazarus 2018 chain traced at defaults; golden cases added); one owner regathering coins it spread out is followed, not called a service; hot-wallet spends of many deposits are services; a sanctioned person's or perpetrator's deposit among many is a service lead naming the holder (majority needed to call it their own wallet); a mixing decision only trusts coins wholly of traced funds; one service verdict per transaction; failed input samples are data errors; Whirlpool Tx0 needs the coordinator fee (else followed); mining payouts High only with half the value checked; Stop ends requests in flight
- [x] Fifth audit fixes (UI and desktop): desktop exports open a save dialog and say where they went; partial results (stopped, data errors) flagged on screen and in every export; PNG is a neutral exhibit with the largest leads listed; the lead's confidence alone on the card; unfetched steps not called "unconfirmed"; an example's limits reset for a new transaction id and non-default limits shown; progress against the budget with pace; continuations keep the whole trail back to the first trace; records block names the swept deposit correctly and flags sanctions with every label on the address; leads at one address grouped; details and list scroll separately; views avoid cutting nodes at the edges; both trace directions on address rows; CSV adds address labels and trace status
- [x] Fifth audit fixes (robustness): a cache written by a newer version is left in place (run without it), only damaged ones are moved aside; trace registry entries removed however a request ends, and a Stop sent before its trace starts is honoured (browser and desktop); Host check accepts any letter case and [::1]; labels reject zero-width and other invisible characters; OFAC updates written under the label lock
- [x] Third correctness audit fixes: labelled perpetrator wallets followed however busy; Whirlpool Tx0 (premix = mixer lead, change followed); Wasabi 1.x mixing levels; postmix merges and chip splits not called CoinJoins; whole-transaction starts check their outputs as endpoints; service and backward continuations carry the right share and mixing; oversized share or minimum refused; small branches listed with their coins; unconfirmed funds at rest are inferences
- [x] Third UI audit fixes: left-to-right kept when routes are revealed (block shift); backward wording for sources; label-named nodes ringed; selecting never toggles off; notice and tools outside the graph; actions at the top of the details card; Back restores the view and reuses the trace; labelled exposure in the summary; "+X BTC hidden" on nodes; level labels on steep lines; CSV lists every transfer into an endpoint
- [x] Second UI audit fixes: records block lists every deposit; fees and unfollowed small branches shown apart (re-run with a lower minimum offered at 5%+); continuations name their source trace; router takes the least-crossing curve; "(N tx)" labels with fan stubs sized to fit; dimmed labels keep 3:1 contrast; busy notice before large redraws; start node never cut in half
- [x] System audit fixes (2026-11-30): Bitcoin cache final only 6 blocks deep (schema 3); Tron replays keep
      the block order of the history (an outflow had been replayed before the inflow that funded it); Safe
      multisigs followed as wallets; a share of 0 refused everywhere (it had traced the whole output or
      transfer); repeated page cursors stop a history; file work off the async workers (the desktop label
      write froze the window); atomic writes unique per call and synced; CLI amounts read as the forms
      read them; built-in packs name their file
- [x] Exports: report JSON, leads CSV, graph PNG
- [x] Mock mode with recorded data; UI unit tests; browser checks with Playwright
- [x] Release workflow for Windows / macOS / Linux installers (unsigned for now)
- [x] Case files: save and reopen investigations with notes (ADR-0013): cases kept on this computer, traces
      saved as found (request, result, what was on screen) and reopened as saved or run again with current
      data; case notes, trace notes and notes on addresses and transactions (with a conflict check between
      windows); export and import of a whole case; the current case named in the top bar
- [x] PDF report (ADR-0014): one trace or a whole case, with the record (time, source, chain tip, label
      digests), every lead with amount, confidence, basis and path, and the investigator's notes marked as theirs
- [ ] Code signing for installers
- [x] Third-party licence notice in release bundles (ADR-0009): `THIRD_PARTY_NOTICES.md` (generated by `tools/third_party_notices.py`, checked current in CI) and LICENSE installed with the app

## Phase 4: Ethereum and Tron
- [x] Blockscout adapter (native, internal, ERC-20 transfers)
- [x] TronGrid adapter (TRX, TRC-20), Tronscan fallback; account-chain cache (`CachedAccount`)
- [x] Ethereum and Tron labels from official sources (`tools/import_official.py`): DEX routers
      and vaults, canonical bridges, Hop, Synapse and Ronin bridges, Tornado Cash pools, USDT issuer; every address checked on
      its chain; wrong-chain and testnet GraphSense labels removed; OFAC ETH/TRX/USDT mapping
      tested
- [x] Deposit-address detection
- [x] Gas-funding links (evidence for deposit addresses)
- [x] Allocation rules: pro-rata (default), FIFO, LIFO, poison, LIBR (account chains; timeline replay per address and asset, exact integer maths)
- [x] Account trace engine, forward and backward, with endpoints (labels, contracts, busy wallets), fees, re-arrivals and seed equivalents (ADR-0012)
- [x] DEX swap decoding (value continues in output token; backward through what was given)
- [x] UI for Ethereum and Tron: transaction page (every transfer, official/look-alike token check), address page (activity newest first, paged), trace form with asset and allocation rule (Poison marked as an upper bound), swaps drawn as their own step, records/freeze blocks, exports with the asset and rule per row, continuations; one trace model shared with Bitcoin (`lib/model.ts`)
- [x] Ethereum and Tron on by default in the app, `chaintrail serve` and the CLI (`eth`/`tron` `tx`, `address`, `trace`), behind the local cache
- [x] Golden cases on real chain data: Exchange 10 (USDT) and Exchange 3 (YEE) on Ethereum, Hamas donations (USDT) and the SDNY 2025 Tether seizure (backward) on Tron
- [x] First real runs' fixes: a transfer known by transaction and index (token lists give no position in the block); Tron blocks take inflows first; a rate-limited source is tried last, not skipped, and the client slows a refusing host down; Tron block-height lookups run in parallel
- [x] UI review fixes: zero address is mint/burn before labels ("Destroyed" leads); only custodial services collect deposits (a wallet paying one DEX pool is swapping); Poison amounts never facts; report carries the seed transfer; structured swap contract on flows and edges; small branches with seed equivalent and mixing; status names the Ethereum/Tron sources; account trails checked
- [x] Real Ethereum UI fixtures (Exchange 10 case: transaction, trace, address) in mock mode and the browser checks; they found an amount label drawn over its own start node (fixed in the router)
- [x] Real Tron UI fixtures (Hamas case: transaction, trace, address) in mock mode and the browser checks
- [x] Phase 4 audit fixes (engine): leads that take more funds later record the mixing (an exchange lead's
      second part through a mixed wallet was shown as a fact); backward swaps at the hop limit counted twice (200%);
      funds parked at the hop limit at a later endpoint counted twice (170%); transfers numbered differently by two
      sources matched by transaction and counterparty (TronGrid TRC-20 lists vs event logs, Tronscan); backward from
      a swap output goes through the swap; swaps not decoded at labelled bridges, mixers or exchanges; a randomized
      test with services, swaps and budgets catches these
- [x] Phase 4 audit fixes (sources, CLI, UI): TRC-20 heights from Tronscan (50 a request); Blockscout waits 120 s for
      answers it computes on demand; the CLI states every lead's amount basis; shares under 100% never shown as
      "100.00%"; golden cases re-read against the documents
- [x] Real backward account trace as a UI fixture (SDNY Tether seizure, Tron); the Ethereum/Tron court cases are on
      the home page's documented cases (live, and recorded in mock mode)
- [ ] Real swap and Poison account traces as UI fixtures (synthetic fixtures cover them today)
- [x] Token balances on the address page (official tokens first, look-alikes flagged, others folded); the freeze
      block re-checks the token's balance too
- [x] Faster Tron token histories: TRC-20 block heights from Tronscan's transfer list (50 a request) instead of one lookup per incoming transfer; lookups only for what Tronscan does not list
- [x] Rule-independent lower bound for amounts after dust or address-poisoning deposits (`certain` on leads, flows and edges; an amount mixed only with dust is a fact; CLI, UI and CSV say "at least X whatever the rule")

## Phase 5: Cross-chain and reports
- [ ] Bridge matching (deterministic where the protocol allows, probable otherwise)
- [ ] Report export: PDF + CSV/XLSX with path, amounts, evidence, confidence (PDF and CSV done, ADR-0014;
      XLSX open)
- [x] Case reproducibility (pinned block heights and label version): every trace records the chain tip when it
      finished and the label data used (SHA3-256 of each pack file and of all of them), in saved traces and
      every export; a saved trace runs again *as of* its recorded tip ("Run again as of block N", CLI
      `--as-of`): later transactions are ignored (address activity counts, contract checks and labels are
      those current when it runs, and the record says so)

## Later
- Watchlists and alerts when traced funds move
- Self-hosted node presets for privacy
- More chains (e.g. BNB Smart Chain via own node, Litecoin via Esplora)
- CoinJoin demixing, ML-based entity classification
- Mobile app (same Tauri codebase)
- Court-oriented reporting (methodology appendix, error rates)
