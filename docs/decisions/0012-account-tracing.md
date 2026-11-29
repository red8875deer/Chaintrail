# 0012: Tracing on account chains (Ethereum, Tron)

**Status:** Accepted (2026-11-28)

## Context
Bitcoin tracing follows coins: every output is spent once, so where traced funds go is a
fact until they are mixed with other coins. Ethereum and Tron have no coins. An address
holds one balance per asset, and value moves by transfers: top-level native transfers,
internal transfers made by contracts, and token `Transfer` events (ERC-20, TRC-20). When
traced funds reach an address that also holds other money, which of its later payments
carried them is an allocation, never a fact. The project needs a method that is exact
where the chain is exact, honest where it is not, and runs on free APIs with no index of
the whole chain (ADR-0001, ADR-0004).

## Decision

### Data: an address's own history, oldest first
The engine asks a source (`ct_providers::AccountProvider`) for:
- `history(address, asset)`: the address's movements of one asset, **oldest first**, in
  pages. For the native coin this includes internal transfers and the **fees** the
  address paid (also for failed transactions and token-only transactions), so the native
  balance can be rebuilt exactly. Failed transactions move no value.
- `tx(hash)`: one transaction with every movement in it, for swap decoding.
- `account(address)`: contract or not, verified contract name, activity counts, balance.

Every movement has a chain position (block, transaction position, position in the
transaction), so histories are ordered exactly where the source gives the position (see the
amendment below for where it does not).

Sources: Ethereum from **eth.blockscout.com** (its REST API v2 for history, transactions and
address details). Tron from **api.trongrid.io**
(`/v1/accounts/{address}/transactions[/trc20]` in ascending order with time filters;
`/wallet/gettransactioninfobyid` for fees and internal transfers), with
apilist.tronscanapi.com as fallback. No API key is required.

**Amendment (2026-11-29, after the adapters and the first real traces).**
- Blockscout's Etherscan-compatible `/api` now allows only about 10 requests per 15 minutes
  without a key, too few to page histories, so the REST API v2 (about 180 a minute) is used
  for everything; its internal-transaction and token lists come newest first and are walked
  down to each page's first block (DATA_SOURCES.md).
- Token transfer lists (Blockscout, TronGrid) do not give a transaction's position in its
  block (`tx_index` 0), while transaction lookups do. The engine therefore recognises a
  transfer by transaction, block and index, never by full position; and on Tron, where
  transactions in one block are unordered, it takes a block's inflows before its fees and
  outflows (TRACING.md §4).
- A source that is cooling down after a refusal is tried last instead of skipped, since the
  others may not offer the call at all (Tronscan has no history).

**Amendment (2026-11-29, Phase 4 audit).**
- Every amount also carries a rule-independent lower bound (`certain`, TRACING.md §5): the
  part that is traced funds under every rule. Dust from look-alike addresses (address
  poisoning) made every later amount an allocation; with the bound, an amount mixed only
  with dust is a fact again, and other amounts say how much of them is certain.
- Transfers are matched across sources by transaction and counterparty when their indexes
  differ (TronGrid's TRC-20 lists number an address's own transfers in a transaction, its
  lookups number event logs, Tronscan uses its own order).

### Allocation: simulate the address's timeline
For each address and asset the trace reached, the engine replays the address's history in
chain order with the traced inflows marked, and splits each outgoing transfer (and each fee)
into a traced and an untraced part under the rule chosen for the trace (TRACING.md §5):

| Rule | Traced part of an outflow |
|---|---|
| **Pro-rata** (default, "haircut") | outflow × traced balance ÷ balance |
| **FIFO** / **LIFO** | from the traced lots in arrival order / reverse order |
| **LIBR** | what takes the balance below the traced amount still held |
| **Poison** | the whole outflow (an upper bound; the report says the total exceeds the seed) |

Arithmetic is exact integer arithmetic on `u128` base units (rounding down; the remainder
of a split goes to the largest part, as for Bitcoin). When more traced funds reach an
address that was already replayed, it is replayed again with all its traced inflows and
only the increase on each outflow is followed, so every rule stays exact and nothing is
counted twice. The accounting invariant holds as for Bitcoin: leads + fees + small branches
= the traced amount (except under Poison, which is labelled as an upper bound).

What is a fact and what is an inference:
- An amount moved from an address that held **only** traced funds of that asset is an
  on-chain fact.
- Once the address held other funds, amounts are allocations under the trace's rule
  (Medium), and the lead records where the mixing happened, exactly as `mixed_in` does for
  Bitcoin.
- A balance rebuilt from history that does not match the source's current balance (e.g.
  staking withdrawals or rewards that are not transfers) is reported, and amounts from that
  address are allocations.

### Endpoints (where tracing stops)
- **Labels** that stop (TRACING.md §2): exchanges, mixers, bridges, sanctioned entities,
  DeFi protocols. Perpetrators' and persons' wallets are followed, as for Bitcoin.
- **Contracts**: a transfer to a contract is not followed into the contract (contract
  balances pool many users). A labelled contract is an endpoint of its category; a
  **swap** is decoded instead (below); any other contract is "sent to a contract
  (unidentified)", with the verified contract name as evidence when there is one.
- **Busy addresses**: an address whose history of the asset is longer than the trace's
  history limit, or whose activity counts pass the busy thresholds, is a likely service
  (Medium), as for Bitcoin.
- **Deposit addresses** (TRACING.md §4.1): an address that receives from others and
  forwards (nearly) its whole balance, each time, to one busy wallet is a service's deposit
  address; the lead is at the deposit address and is named from the destination's label.
  An address whose native gas was first paid by that same wallet strengthens the link.

### Swaps: value continues in the output asset
When traced funds leave an address to a contract and the same transaction pays the same
address another asset (a DEX swap), the trace continues at that address in the received
asset, with the traced share of the sent amount applied to the received amount. The edge
says "swapped X for Y" and names the DEX from labels when it can. Amounts after a swap are
allocations (Medium).

### Reports and the UI
Account traces produce a report with the same concepts as Bitcoin (seed, leads, flows,
stats, labels passed, accounting) where every amount carries its **asset** and is a `u128`
in base units, written in JSON as a **decimal string** (wei do not fit a JavaScript number).
The UI formats amounts with BigInt helpers, as it already does for satoshis.

## Consequences
- Following an address costs its whole history of the asset up to the funds' exit; busy
  addresses stop early, which is also where services usually are.
- Allocation rules are selectable per trace and recorded in the report; the default stays
  pro-rata (no single payment is overstated).
- Tokens other than the ones the project tests (USDT, USDC) work the same way; spam tokens
  with absurd amounts are flagged, not parsed (`AmountError::Overflow`).
- Bridges are endpoints until Phase 5 matches them across chains.
