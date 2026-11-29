# Data sources

All sources are free. Each was checked from a development machine on **2026-11-25**
(Ethereum and Tron again on 2026-11-28/29, below).
Rate limits are mostly unpublished or change without notice, so the client uses
conservative per-host limits and backs off on HTTP 429 (waiting at most 15 seconds for a
Retry-After). A source that keeps failing (rate limited, down, or blocking with 401/403/451)
is skipped for 60 seconds and the fallback is used directly. A response that cannot be
right (a spend list that does not match the transaction's outputs) is reported as a data
error and never cached.

## Chain data

| Chain | Primary | Fallback | Key needed | Notes |
|---|---|---|---|---|
| Bitcoin | mempool.space (Esplora API) | blockstream.info (Esplora API) | No | Address stats, address txs (25/page), tx detail with prevouts, **outspends** (needed for forward tracing), historical BTC price in USD/CAD |
| Ethereum | eth.blockscout.com (REST API v2) | — (Etherscan needs a key; not used) | No | Native, internal and ERC-20 transfers, transactions, address details. Blockscout itself is open-source |
| Tron | api.trongrid.io | apilist.tronscanapi.com (account, tx, tip only) | No (an optional free key raises TronGrid's limits; not used) | TRX transfers with internal transfers and fees, TRC-20 transfers, transaction info with event logs |

### Ethereum: eth.blockscout.com (checked 2026-11-28/29)

Code: `ct_providers::Blockscout` (`crates/ct-providers/src/blockscout.rs`), fixtures in
`crates/ct-providers/tests/fixtures/blockscout`.

| Need | Endpoint |
|---|---|
| Address transactions, oldest or newest first | `/api/v2/addresses/{a}/transactions[?sort=block_number&order=asc]` |
| Internal transactions (newest first only) | `/api/v2/addresses/{a}/internal-transactions` |
| ERC-20 transfers, one token or all (newest first only) | `/api/v2/addresses/{a}/token-transfers?type=ERC-20[&token={contract}]` |
| Transaction, its token transfers and internal transactions | `/api/v2/transactions/{h}`, `.../token-transfers`, `.../internal-transactions` |
| Block hash when the transaction view lacks it | `/api/v2/blocks/{n}` |
| Address details and counts | `/api/v2/addresses/{a}`, `.../counters`, `.../tabs-counters` |
| Current ERC-20 balances (address page, freeze block) | `/api/v2/addresses/{a}/token-balances` (NFTs left out) |
| Tip | `/api/v2/main-page/blocks` |
| Unfetched internal transactions of 2015-2017 blocks (status `"2"`) | `/api?module=account&action=txlistinternal&startblock=…&endblock=…&offset=1` |

Observed:
- **Slow first answers:** Blockscout computes some lists on demand: the internal transactions
  of a 2019 transaction it had not traced before took 50 s (an empty list, 2026-11-29). The
  client waits up to 120 s for eth.blockscout.com (`PUBLIC_HOST_TIMEOUTS`), 30 s elsewhere.
- **Limits:** REST v2 answered `x-ratelimit-limit: 180` per minute without a key. The
  Etherscan-compatible `/api` allowed only **10 requests per 15 minutes** per server
  (`Too many requests. Increase limits now at https://dev.blockscout.com`, HTTP 429 or 200),
  so it is used for one rare check only. The client waits 400 ms between requests.
  Requests need a `User-Agent` (sent: `chaintrail/<version>`).
- **Paging:** 50 rows a page, keyset `next_page_params`. A keyset can be built to start at
  any block (`block_number` + position; the transaction list also needs `hash`,
  `inserted_at`, `value` and `fee` present, any value). A keyset the server does not accept
  is silently ignored (the list restarts at the newest row), so rows outside the requested
  range are a bad response. Internal and token lists cannot sort oldest first: oldest-first
  pages read them newest first down to the page's first block and keep what was read in
  memory (an address with more than 10,000 rows to read is refused as too busy).
- **Positions:** internal transactions carry `transaction_index` and trace `index`; token
  transfers the block-wide `log_index` but no transaction position.
- **Fees:** `fee.value` is the actual fee (gas used × effective gas price for EIP-1559).
  Blob fees of EIP-4844 transactions are not in it.
- **Data gaps:** some 2020 transactions have `gas_used` 0 (impossible; their fee is unknown:
  refused as a bad response when needed). Internal transactions are fetched after the
  blocks: blocks below 4,000,000 lack them in many places (status `"2"` for any such
  range; native history there is refused), and single later blocks can stay unfetched for
  a while (one near 23,397,500 in Nov 2026; not detected).
- **Counts:** `/counters` is often 0 or far too low (29, later 61, transactions for the
  Uniswap V2 router); `/tabs-counters` is exact up to 50 and says 51 for "more". Account
  counts are the larger of the two: a lower bound.
- EIP-7702 delegated accounts are reported as contracts (`proxy_type: eip7702`); they are
  treated as ordinary accounts.

### Tron: api.trongrid.io, apilist.tronscanapi.com (checked 2026-11-28/29)

Code: `ct_providers::TronGrid`, `ct_providers::Tronscan`; fixtures in
`crates/ct-providers/tests/fixtures/{trongrid,tronscan}`.

| Need | Endpoint |
|---|---|
| Account's transactions (TRX, call values, internal transfers, fees) | `/v1/accounts/{a}/transactions?only_confirmed=true&order_by=block_timestamp,asc (or desc)&limit=200&min_timestamp=…&max_timestamp=…&fingerprint=…` |
| TRC-20 transfers | `/v1/accounts/{a}/transactions/trc20?…[&contract_address=…]` (same parameters) |
| Transaction and its info (fee, result, internal transfers, event logs) | `/wallet/gettransactionbyid?value=…`, `/wallet/gettransactioninfobyid?value=…` |
| Block hash, tip | `/wallet/getblock?id_or_num=…&detail=false`, `/wallet/getblock?detail=false` |
| Token decimals and symbol | `/v1/trc20/info?contract_list=…` |
| Account, contract name, current TRC-20 balances (`trc20`) | `/v1/accounts/{a}`, `/wallet/getcontract?value=…&visible=true` |
| Tronscan fallback | `/api/account?address=…`, `/api/contract?contract=…`, `/api/token_trc20/transfers?relatedAddress=…&limit=1`, `/api/transaction-info?hash=…`, `/api/block?number=…`, `/api/system/status` |
| TRC-20 block heights (50 a request) | Tronscan `/api/token_trc20/transfers?relatedAddress=…&contract_address=…&start_timestamp=…&end_timestamp=…&limit=50&start=…` |

Observed:
- **Limits:** TronGrid sends no rate-limit headers and did not refuse requests at about
  2 per second; the client waits 500 ms (Tronscan: 1 s). Tronscan's `/api/accountv2` needs
  a key (HTTP 401) and is not used.
- **Ordering:** both lists sort by block timestamp only; transactions of one block come in
  varying order, and no endpoint gives a transaction's position in its block without
  downloading the block. `min_timestamp`/`max_timestamp` compare by the second.
- **TRC-20 list:** no block number and no event index; it also lists `Approval` events
  (skipped). Heights are taken from the account's transaction list, then (when 3 or more
  blocks are still missing) from Tronscan's `/api/token_trc20/transfers?relatedAddress=…&contract_address=…&start_timestamp=…&end_timestamp=…&limit=50&start=…`
  (newest first, with `block`; used only where Tronscan lists the same transaction at the
  same block time; checked 2026-11-29 against transaction info for the Hamas case's deposit
  address), and for the rest from transaction info, one lookup each.
- **Fees:** `ret[0].fee` (list) and `fee` (transaction info) are the TRX burned by the
  sender; Tronscan's `cost.fee` is only the "other" part (total = `net_fee` + `energy_fee`
  + `multi_sign_fee` + `memoFee` + `fee`). Energy paid from staked or rented resources costs
  no TRX.
- **Counts:** TronGrid has no counters (its account summary counts one page of 200: a lower
  bound); Tronscan counts transactions and TRC-20 transfers.
- **Not in the history:** TRC-10 assets (ignored), staking (freeze/unfreeze), voting
  rewards and other balance changes that are not transfers between addresses.

### Not supported (yet), and why

- **BNB Smart Chain:** no free address-history source found. Etherscan v2 returns
  *"Free API access is not supported for this chain"* for `chainid=56` (checked
  2026-11-25). Possible later via a self-hosted node.
- **Solana:** full history is too large to self-host; free APIs are too limited for tracing.

## Prices

- **BTC:** mempool.space `/api/v1/historical-price` (USD, CAD and others), full history.
- **ETH and ERC-20:** Blockscout returns a `historic_exchange_rate` per transaction (not
  read yet).
- **Stablecoins (USDT, USDC):** treated as 1 USD, flagged if a depeg period applies.
- **CoinGecko public API:** only the last 365 days without a paid plan. Not relied on.

## Attribution (labels)

Implemented in Phase 2; Ethereum and Tron sources added in Phase 4. Every imported pack, its
original source, and every pack or source that was **not** imported (with the reason) is listed
in [`data/labels/SOURCES.md`](../data/labels/SOURCES.md). Before a pack is added, its addresses
are checked on their chain: official contract lists with `tools/import_official.py
--check-chain` (every address must have contract code), and GraphSense packs by the review
recorded in `tools/import_graphsense.py` (wrong-chain and testnet entries are skipped there).
Confidence mapping for GraphSense data: authority / service-owned / ledger data → high,
research ("forensic") → medium, web crawl or untrusted → low.

| Source | Licence / terms | Use |
|---|---|---|
| OFAC SDN list (sanctionslistservice.ofac.treas.gov) | US government work, public domain | Sanctioned addresses |
| Exchange proof-of-reserves address lists (published by the exchanges) | Published for public verification | Exchange wallets |
| Protocol documentation and official deployment records (contract addresses of DEXs, bridges, mixers) | Public facts; taken only from documentation or permissively licensed official repositories (a list that exists only under BUSL is not used) | DeFi / bridge / mixer contracts (`tools/import_official.py`) |
| Ledger data (e.g. `owner()` of the USDT contracts) | Public | Token issuers (`tether-usdt-issuer`); re-checked with `--check-chain` |
| GraphSense TagPacks (github.com/graphsense/graphsense-tagpacks) | Repository is MIT; **each pack must be checked individually**, some are derived from sites whose terms forbid redistribution | Candidate import, pack by pack |
| Blockscout public tags (shown live from the API) | Displayed with attribution, not copied into our dataset | Live hints |
| Our own heuristics | — | Behavioural classification (e.g. "likely exchange") |
| User-added labels | User's own | Stored locally, optionally contributed back |

**Not used:** scraping explorer label pages (e.g. Etherscan name tags). Their terms forbid
it, and it would put the project at legal risk.

## Privacy

Every public API sees the addresses you query. Self-hosting removes this:

- Bitcoin: Bitcoin Core + electrs/Esplora (~0.7 TB disk)
- Ethereum: an archive node with traces (multi-TB) or a self-hosted Blockscout
- Tron: java-tron full node (multi-TB)

All are free software. The Esplora adapter takes a base URL in code, but the app does not
yet offer a setting for it (planned); until then every query goes to the public services
above, and on fallback to both.
