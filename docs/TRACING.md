# Tracing methodology

What the engine does, how it decides, and how it reports uncertainty.
This document is the reference; code comments link back to the section that justifies them.

## 1. What a trace produces

A trace starts from a **seed** (an address, a transaction, or a specific output/transfer)
and a **direction**:

- **Forward:** where did these funds go?
- **Backward:** where did these funds come from?

It produces:

1. **Leads:** endpoints the funds reached, each with entity, category, amount, share of
   the traced funds, time, the path taken, and a confidence.
2. **Funds at rest:** amounts still sitting in unidentified wallets (possible freeze or
   watch targets).
3. **Dead ends with reasons:** e.g. "entered Monero via swap service", "hop limit reached",
   "below value threshold". An amount below the threshold that reaches an address already
   known as an endpoint in the same trace (a label, or an address check already made) still
   counts toward that endpoint, e.g. a small test payment before the main deposit. No extra
   lookups are made for small amounts.
4. **The graph:** every hop, for visual review.
5. **A record of what it was made with** (`data`): the app version, the data source, whether
   the local cache was used, the chain tip when the trace finished (nothing it read is in a
   later block; cached spend status can be up to the cache's lifetime older) and the label
   data: the SHA3-256 of every label pack file and one digest over all of them. Saved traces
   (ADR-0013) and every export carry it, so a trace says exactly which chain data and label
   data it reflects.

**As of a block.** A trace can be run as the chain stood at a block (`as_of_height`; a saved
trace re-run at its recorded tip): Bitcoin spends in later blocks, or not yet confirmed, are
treated as not made (the coin is "at rest as of block N", a fact as of that block); account
histories leave out every later movement. The seed must be confirmed at or below the block.
What is not historical is said wherever the block is shown: address activity counts (the
busy-wallet check), contract checks and labels are those current when the trace runs.

## 2. Endpoints (where tracing stops)

| Category | How it's recognised |
|---|---|
| Exchange / custodial service | Label match; or behaviour (deposit sweeps, huge consolidation txs, very high counterparty count) |
| Token issuer | Label match (e.g. the owner of the USDT contract, read from the ledger): redeemed tokens end there, so the issuer can be asked for records |
| Mixer / tumbler | Label match (e.g. Tornado Cash pools); CoinJoin transaction patterns |
| Bridge | Known bridge contracts / deposit addresses; trace continues on the other chain when the bridge event can be matched |
| DeFi protocol / DEX | Known contracts; for swaps, value continues in the output asset |
| Sanctioned | OFAC SDN list match |
| Darknet market, gambling, payment processor, wallet service | Label match |
| Swap service (instant exchanger) | Label match; behaviour |
| Funds at rest | Unspent / unmoved balance |

Wallets of **perpetrators** (labels of category ransomware, hack, scam, terrorist financing)
and of individuals are **not** endpoints: the funds are followed through them and the label
is listed as passed through. (A ransomware label on the first hop would otherwise end the
trace before the funds reach an exchange or a seizure.)

An endpoint found by **label** has the label's confidence. An endpoint found by
**behaviour** is reported as e.g. "likely exchange (unidentified)" with medium/low
confidence and the evidence.

### How tracing proceeds (implemented for Bitcoin)

- Branches are followed **largest amount first**, so a limited budget goes to the biggest
  flows. Limits: `--max-hops` (default 8), `--max-txs` (default 100), and a minimum branch
  size (default 0.1% of the traced amount, at least 1,000 sats; for traces under
  100,000 sats the floor is 1% of the amount). A minimum larger than the traced amount, or a
  continuation share larger than the start, is refused rather than clipped.
- The **seed address is never treated as an endpoint**, also when funds come back to it later
  (change to itself): you chose to trace from it, even if
  it is busy or labelled (scam collection addresses often are), and forward its sweep
  together with many other addresses is not a service stop either (a scammer gathering
  victims' payments looks the same; the note on the edge says both readings). Its label,
  if any, is listed. Backward, a start transaction that is a service payout does stop: that
  is where the funds came from; a consolidation at the start does not (its inputs are).
  Tracing forward from a **whole transaction**, its outputs are where the funds went: each is
  checked like any other address (an output to a labelled exchange is an endpoint at hop 0).
- **Hops** are counted the same way in both directions: a lead is at most `max-hops`
  transactions away from the seed. Each coin keeps the shortest route by which the funds
  reached it, and its hop count and path always agree. Branches are followed largest
  first, so a coin can first arrive by a long route: one stopped at the hop limit is
  checked again at the end and followed if a shorter route reached it meanwhile.
- **Backward**, each traced output of a transaction is credited only with what it received,
  and a whole transaction traced back is drawn as the transaction itself. Funds from a
  CoinJoin or a service payout are drawn as coming from that transaction (not from one of
  its input addresses); funds entering a CoinJoin are drawn coin by coin.
- Small amounts that reach an address already known as an endpoint count toward it.
- Transactions fetched only to look at (the age of a consolidation's inputs, whether they
  came out of CoinJoins) do not use the trace's transaction budget.
- **Accounting always balances:** leads + fees + small branches = the traced amount.
  Forward, fees and rounding go to "fees". Backward, rounding goes to the largest input.
- Leads that stop because of limits or data errors are reported as **not followed**,
  separately from real endpoints. They and funds at rest are one lead per coin
  (`txid:vout`), so each can be continued, or frozen, exactly.
- Branches under the minimum are counted as "small branches"; the 200 largest are listed with
  their coin (`small_branches`), so they can be traced on their own.
- Funds at rest in an **unconfirmed** transaction are an inference (Medium), not a fact: the
  transaction can still be replaced or dropped. Any lead whose route passes through an
  unconfirmed transaction is at most Medium and says so (in its evidence, or for a label in
  its title: "reached through an unconfirmed transaction").
- **Data errors are never silent.** An address check that fails, a transaction whose
  outputs exceed its inputs, a coin reported spent without its spending transaction, or
  any other bad answer stops that branch as "not followed: data error" with the reason; the
  report counts failed address checks. A check made to decide a transaction's shape (the
  age or origin of its inputs) that fails also stops the branch as a data error: the
  verdict would otherwise rest on missing data.
- **One verdict per transaction.** Whether a transaction is a service (sweep, payout) is
  decided once, so every traced input of a sweep gets the same answer. If any input comes
  from the start address, the start-address rules below apply to all of them.
- **Limits limit requests too.** Once the transaction budget is used up, no more lookups
  are made: a coin is followed only if where it went is already known, else only labels and
  earlier checks apply and it is "not followed: budget". Address checks have their own
  budget (3 per transaction of the budget); past it only labels are used and the report
  says how many were skipped. Past 200 branches cut by the budget, they are reported per
  transaction. Address activity counts are cached for 7 days (they only grow), so repeat
  traces need no lookups.
- **Stopping.** A running trace can be stopped: it reports what it found, and the branches
  still open are "not followed: trace stopped by you".
- A transaction with several traced inputs is processed once per input, so a coin can be
  reached again after it was followed: that later part goes the same way whatever its size
  (it is never filed as a separate small branch), and the parts of one transfer are reported
  as one flow.

### Labels during a trace

- A labelled address **stops** the trace if its category is an endpoint (see §2: not
  individuals or perpetrators) and its confidence is at least the stop level (Medium by
  default).
  Weaker labels are listed as "labelled addresses passed through" and tracing continues.
- An address on a sanctions list as an **individual** (OFAC "Individual" entries) is a
  person's wallet: it is followed through like a perpetrator's and shown as sanctions
  exposure. Sanctioned **entities** (exchanges, mixers, markets) stop the trace.
- An address labelled as a perpetrator or an individual is **followed through** whatever its
  activity: the busy-wallet check is not applied to it (the 2020 Twitter-hack scam address
  collected hundreds of victim payments and later dust, so it looks "busy").
- A consolidation or payout whose **input addresses are at least half such addresses** (a
  perpetrator label or a sanctioned individual, at the stop level or above) is that
  wallet's own transaction, not a service's: it is followed, and the edge says which label
  decided it. Fewer are customers' deposits at a service (§3.3a, "Listed holders").
- A service detected by **transaction shape** (deposit consolidation, batch payout) is
  **named** from labels on addresses of the same wallet: any labelled input of the
  transaction (common-input ownership), or, for consolidations, the address that received
  the swept funds (capped at Medium). The lead's confidence is the lower of the shape's and
  the label's, and its evidence includes the label's source link.
- A CoinJoin is named when a labelled mixer address (e.g. a coordinator fee address)
  appears in it.
- When several labels exist for an address, the strongest wins; at equal confidence a
  sanctions label is shown first, then the user's own labels.

## 3. Bitcoin (UTXO) heuristics

Each heuristic returns a score in `[0,1]` and evidence text. Scores combine into a
confidence level: Certain / High / Medium / Low.

### 3.1 Common-input ownership (clustering)
Inputs spent together in one transaction are usually controlled by one wallet.
**Disabled** for transactions that look like CoinJoins (3.3), because applying it there
merges unrelated people (the "supercluster" failure).
Reference: Meiklejohn et al., *A Fistful of Bitcoins*, IMC 2013.

### 3.2 Change detection
For a payment with two or more outputs, which output returns to the sender? Each signal
votes for one output; votes for the same output combine (noisy-OR), votes for different
outputs cancel (`best × (1 − runner-up)`), so conflicts end up Low.

| Signal | Weight | Rule |
|---|---|---|
| Address reuse | 0.95 | Exactly one output pays an input address |
| Script type | 0.70 | All inputs share a type and exactly one output has it |
| Round payment | 0.65 | Other outputs are round (≥ 4 trailing zeros in sats), this one is not (≤ 2) |
| Optimal change | 0.55 | Exactly one output is smaller than every input (2+ inputs) |

Score → confidence: ≥ 0.85 High, ≥ 0.6 Medium, else Low (not followed as "same owner").
Planned: fresh-address and fiat-round signals. Weights are initial values to be calibrated.

Reference: Kappos et al., *How to Peel a Million*, USENIX Security 2022.

### 3.3 CoinJoin detection
| Kind | Rule | Confidence |
|---|---|---|
| Whirlpool-style | 5–8 inputs, same number of outputs, all outputs equal | High |
| WabiSabi (Wasabi 2.x) | ≥ 50 inputs and outputs, ≥ 50% of outputs are standard denominations (2ⁿ, 3ⁿ, 2·3ⁿ, 10ⁿ, 2·10ⁿ, 5·10ⁿ sats ≥ 5,000) | High |
| Generic (JoinMarket, Wasabi 1.x etc.) | ≥ 3 equal outputs, at least as many inputs but at most 6 per equal output, inputs from 2+ addresses, ≤ one change per mixed output (outputs at any repeated value count as mixed: Wasabi 1.x pays several levels v, ~2v, ~4v…) | Medium (High with ≥ 5 equal) |
| Chip split (ChipMixer-style) | ≥ 5 outputs of one value 2ᵏ × 0.001 BTC, nothing else but at most one small remainder, inputs from 2+ addresses | Medium |

**Lightning channels.** A transaction whose single input spends a 2-of-2 multisig (from its
witness script) and that is a commitment transaction (BOLT 3 locktime and sequence markers)
or pays at most two outputs is a likely channel close. While a channel is open, payments move
off-chain, so the balances its close pays are not the coins that went in: from the close on,
amounts are allocations (Medium) and the edge says why. Other 2-of-2 wallets exist, so this
is a likelihood, not a fact; funding outputs are only recognised when they are spent.

**Mining pool payouts.** Traced back, a batch payout whose sampled inputs (up to five, the
largest) are all newly mined coins (coinbase outputs) is a mining pool paying its miners:
the lead is "Likely mining pool payout: newly mined coins" with the blocks as evidence, not
an unnamed service. It is High only if the sampled inputs hold at least 50% of the input
value (`MINED_HIGH_COVERAGE_PCT`); otherwise Medium, and the evidence gives the share
checked.

**Change in a CoinJoin.** In rounds with a single equal amount *e* (JoinMarket style), a
participant's change is identified by arithmetic: for an input of value *v*, exactly one
output of value *v − e* give or take the fees (at most 1% of *e*, or 10,000 sats) that no
other input also matches. Forward, that part of the traced coin is followed as change and only
the rest is the mixer lead; backward, a traced change output is traced back through its own
input, whose address is checked like any other input's (an exchange paying into the round
is an endpoint). Amounts after that are inferences (Medium), since identifying the change is. Rounds
with several mixing levels (Wasabi 1.x) are not matched.

A **Whirlpool Tx0** (one wallet preparing coins: ≥ 2 equal "premix" outputs above a pool
amount — 0.001, 0.01, 0.05 or 0.5 BTC — by at most 5% for fees, never exactly the pool
amount, an OP_RETURN, and at most 3 other outputs for the coordinator fee and change) is not
a CoinJoin and not a batch payout. It is High only when an output equals the coordinator's
fee for the pool (5% of the pool, or half that with a discount code) and it was confirmed
before 24 April 2024, when the Samourai coordinator was shut down; otherwise Medium.
Forward, a High Tx0's premix outputs become one mixer lead "Likely entering Whirlpool"; its
change and fee outputs are followed as usual. A Medium one is followed like any
transaction: if its outputs do enter Whirlpool, the mix is recognised one hop later.
Backward it is an ordinary transaction (one owner).

In every kind, the equal outputs must go to separate addresses (at least 90% distinct):
equal outputs paid to one address are one owner splitting or consolidating funds (seen in
the WannaCry cash-out: 727 inputs into 6 × 500 BTC to one address). Exchange batch payouts
(few inputs, many outputs) and consolidations are explicitly not CoinJoins. Titles of
CoinJoin leads say "Likely mixed in …": the pattern is strong evidence, not proof. A CoinJoin is an endpoint of type *mixer* unless demixing (later phase) gives a
high-confidence link.

### 3.3a Service detection by behaviour
| Signal | Low (noted, trace continues) | Medium (stops) | High (stops) |
|---|---|---|---|
| Consolidation: ≤ 2 recipients (distinct output addresses), many distinct input addresses | ≥ 20 | ≥ 50 | — |
| Service spend: more recipients, but at least 5 distinct input addresses per recipient (a hot wallet sweeping deposits while paying out) | ≥ 20 | ≥ 50 | — |
| Batch payout: many distinct output addresses, fewer inputs | ≥ 20 | ≥ 50 | ≥ 100 |
| Busy address: transactions and spent outputs | — | ≥ 1,000 and ≥ 100 | ≥ 10,000 and ≥ 1,000 |

The busy-address counts are the address's whole history to date (the free API gives no
counts as of a date); the evidence says so. An address that became busy only after the
traced transfer can therefore be over-reported: check the dates for older cases.

**Dormancy rule:** before a consolidation is treated as a service, the five largest inputs
are checked. If most had been unspent for more than 90 days, it is an owner consolidating
old coins (for example a thief moving stolen funds years later), not a service sweeping
fresh deposits, and the trace continues through it. Measured on real transactions: exchange
and darknet-market sweeps had input ages of 0–40 days; the 2016 Bitfinex thief's 2022
consolidations about 2,009 days. The `bitfinex-2016-hack` golden case fails without this rule.

**Post-mix rule:** a consolidation whose inputs are at least 80% standard CoinJoin amounts
*and* most of whose sampled inputs were created by CoinJoin transactions is one user merging
mixed coins (where the trail continues), not a service. Round amounts alone are not enough:
ordinary deposits are often round too.

**Regathering rule:** a consolidation that pays a chosen amount (one of exactly two outputs
is a multiple of 0.01 BTC, `CHOSEN_AMOUNT_UNIT`) plus change, and whose sampled inputs
(the five largest) were mostly funded by one address (at least 3, and 60%, of them:
`REGATHER_MIN_FUNDED`), is one owner gathering coins it had spread out, not a service: a
sweep moves everything, less the fee, and deposits come from many senders. It is followed,
and the edge's note gives both readings (if it is a service paying out, the chosen amount
went to its customer). Measured on the 2018 Lazarus case (golden `lazarus-2018-regather`):
79 addresses, each funded by one withdrawal from the same wallet, paying exactly 3,800 BTC.

**Listed holders of deposits.** A perpetrator's or a sanctioned person's labelled address
makes a consolidation that wallet's own (followed, see §2) only when such addresses are at
least half of its input addresses. A few among many are that person's deposits at a
service: the trace stops there, and the lead says whose deposit it is ("deposit of … swept
together with …") with the label's source. A sanctioned person's address swept with 20 or
more others (Low by shape) is such a deposit too (Medium): OFAC lists persons' exchange
deposit addresses.

Small fan-outs are not treated as services because launderers also spread funds over a few
dozen mule addresses. Addresses that only receive (donation addresses, dust targets) are
not treated as services.

### 3.4 Peel chains
Repeated pattern: large input → one small output + one large change → repeat.
Followed automatically along the change side; each peel is a candidate lead.

A peel chain is one flow however long it is (the 2018 Lazarus chain in the golden cases runs
about 45 steps), so **steps along its change do not count toward `max-hops`** (a lead's
`hops` is still the real number of transactions) and are fetched **outside the transaction
budget**, up to `MAX_CHAIN_TXS` (250) per trace. The budget is left for the payments peeled
off, which are where the funds are cashed out. The report counts these fetches
(`chain_txs`). Only High-confidence peel steps (`is_peel_step`) qualify.

## 4. Ethereum and Tron (account) heuristics

How account traces work is decided in ADR-0012; in short (implemented in
`crates/ct-trace/src/account`):

- **Timeline replay.** For every address and asset the trace reaches, the address's history
  of that asset is read oldest first (with the fees it paid, for the native coin) and
  replayed with the traced inflows marked. Each outgoing transfer and fee is split into a
  traced and an untraced part under the trace's allocation rule (§5). When more traced
  funds reach an address already replayed, it is replayed again and only the increase on
  each outflow is followed.
- **Facts and allocations.** An amount moved from an address that held only traced funds of
  that asset is an on-chain fact; once it also held other funds (or the history needed a
  credit it does not show, such as staking withdrawals), amounts are allocations (Medium)
  and the lead says where the mixing happened. Every lead, flow and graph edge also carries
  the part of its amount that is traced funds **whatever the rule** (`certain`, §5): when
  only dust was mixed in (address poisoning), that is the whole amount and the amount is a
  fact again.
- **Endpoints.** Labels that stop (§2); contracts (funds sent to a contract are pooled:
  "Sent to a contract", named from labels or the verified contract name), except
  smart-contract wallets, which hold their owners' funds like a plain address and are
  followed through (Safe multisigs, by their verified name `GnosisSafeProxy` or
  `SafeProxy`, `CONTRACT_WALLET_NAMES`); busy addresses
  (1,000+ transactions or token transfers: Medium, 10,000+: High, `ACCOUNT_SERVICE_*`; or a
  history longer than the trace's history limit); deposit addresses (§4.1). Perpetrators'
  and persons' wallets are followed. Backward, tokens issued by the zero address (Tron:
  its "black hole" address) end as "Newly issued", and credits the history does not show as
  "Credited without a transfer". Forward, funds sent to the zero address are "Destroyed"
  (burned; a fact). The zero address is recognised before labels (a label on it would hide
  every mint and burn).
- **Same transfer, two sources.** A transfer is recognised by its transaction, block and
  index within it, not by its position in the block: token transfer lists (Blockscout,
  TronGrid) do not say where a transaction sits in its block, while the transaction
  lookup does. When the indexes differ too (TronGrid's TRC-20 lists number an address's own
  transfers in a transaction, its lookups number event logs; Tronscan uses its own order),
  the transfer is the one of the same transaction with the same counterparty (and at least
  the amount).
- **Order within a Tron block.** Tron sources do not give the order of transactions in a
  block, so within one block incoming transfers are taken to come first, then fees, then
  outgoing transfers (an address cannot spend what it has not received). Ethereum
  histories are in exact chain order.
- **Swaps** (§4.3) continue in the asset received.
- **Accounting.** Every lead says how much of the seed amount it stands for
  (`seed_equivalent`, equal to its amount unless swapped): leads + fees + small branches
  = the traced amount, except under Poison. A tiny replay correction that cannot be taken
  back is counted in `over_allocated`.
- **Limits.** Max hops (transfers from the seed), max addresses (histories read) and the
  history limit per address (default 2,000 movements).

### 4.1 Deposit-address detection
Exchanges give each customer a deposit address that forwards (sweeps) everything to a
hot wallet shortly after receiving it. An address that receives from outside and forwards
its full balance to the same high-volume wallet is a deposit address; the destination
is the exchange's hot wallet.
Reference: Victor, *Address Clustering Heuristics for Ethereum*, FC 2020.

Implemented (`ct_heuristics::account::deposit_pattern`): every payment the address made in
the asset went to one wallet and left at most 1% of the payment behind
(`SWEEP_LEFTOVER_PER_MILLE`); it received from at least one other address; and the common
destination is a custodial service by label (exchange, token issuer, swap service, payment
processor, wallet service, gambling, darknet market, sanctioned, unidentified service) or
busy and not a contract. A wallet that always pays the same DEX pool, bridge, DeFi protocol
or mixer is swapping or bridging, not depositing (its swaps are decoded, §4.3). Medium; High with 3+ sweeps from 2+
senders, or when a token deposit address got its first native coin (to pay the sweep's fee)
from the collecting wallet itself (gas funding, §4.2; the funder is listed as evidence
either way). The lead is at the deposit address, named from the destination's label when it
has one ("Likely Exchange X: deposit address").

### 4.2 Other links
- Gas funding: the address that paid a fresh wallet's first gas fee.
- Contract deployer relationships.
- Token approvals granted to the same spender.

### 4.3 Value through DeFi
Swaps on DEXs are decoded so the trace continues in the output token instead of stopping
at the router contract.

Implemented: when traced funds leave an address to a contract and the same transaction
pays that address another asset, the trace continues at the address in the received asset:
the traced share of what was sent, applied to what came back (an allocation, Medium). The
graph shows the swap through the contract; the edge names it from labels or the verified
contract name; both sides of the swap carry the contract (`swap` on flows and graph
edges). Backward, funds that came out of a swap are traced back through what the
recipient gave in the same transaction. Swaps that pay a different address (swap and send)
end at the contract.

## 5. Allocation in mixed wallets

When traced funds land in a wallet that also holds other money, which outgoing payments
carry the traced funds? Selectable rules:

| Rule | Meaning |
|---|---|
| **FIFO** | First in, first out |
| **LIFO** | Last in, first out |
| **Pro-rata (haircut)** | Each outgoing payment carries a proportional share |
| **Poison** | Every outgoing payment counts as fully tainted (upper bound) |
| **LIBR** | Lowest intermediate balance rule |

The default for automatic tracing is **pro-rata** (no single payment is overstated). On
Bitcoin every rule but pro-rata is planned; on Ethereum and Tron all five are implemented
(`ct_trace::account::allocate`, exact `u128` arithmetic with 256-bit intermediate products).
Shares are rounded down to the satoshi (within one split, the remainder goes to the largest
output); what rounding loses is counted as fees, so amounts can be a few satoshis below a
coin's value when several traced coins meet in one transaction.
The rule used is recorded with every trace. Under Poison, once other funds have been
counted as traced (they arrived while traced funds were held, or were held when traced
funds arrived), every later amount from that address is an upper bound, never a fact.

**Rule-independent lower bound (account chains).** However the rules disagree, a payment
can carry other funds only up to what the address could hold of them when it paid: that is
most if every earlier payment took the traced funds first. So at least *payment − the most
other funds it could have held* of each payment is traced funds under **every** rule
(`ct_trace::account::lower_bounds`; tested against all five rules). The bound is carried
from address to address on the certain parts only (the uncertain part of a traced inflow
counts as other funds), so it holds for the whole path. Backward, the least each source
must have paid into an outflow is found the same way, per source. A swap's output has no
bound (amounts after a swap are allocations, ADR-0012). Leads report it as `certain`:
- `certain` = amount: the amount is an on-chain fact whatever the rule. This is the usual
  case after **dust** from look-alike addresses (address poisoning): the few units cannot
  have replaced the traced funds. Funds at rest and branches not followed are then facts
  (Certain); identifications keep their own claim.
- 0 < `certain` < amount: the amount is an allocation; "at least `certain` of it whatever
  the rule" is shown next to it.
- `certain` = 0: nothing is certain (the other funds could have covered the whole payment).

## 6. Confidence

| Level | Meaning |
|---|---|
| Certain | On-chain fact |
| High | Deterministic protocol match or multiple strong signals agree |
| Medium | One strong signal, or several weak ones agree |
| Low | Weak or single weak signal; shown but never followed automatically |

A path's confidence is the **lowest** confidence of any hop on it.

**Amounts after mixing are allocations, not facts.** A lead's amount is an on-chain fact
only if the traced funds were never mixed with other funds on the way (forward: every input
of each transaction was a coin wholly made of traced funds that were never mixed — a coin
only partly traced, or a share after mixing, counts as other funds; backward: every output
with value was traced; fees are not other funds). A trace continued with only part of an output starts as an
allocation. After mixing, amounts are pro-rata shares: the lead records the transaction where the
funds were first mixed (`mixed_in`), shows "pro-rata share", and a lead that would be a
fact (funds at rest, not followed) becomes an inference about the amount (Medium) whose
evidence names that transaction. Identifications (labels, service and CoinJoin detection)
keep their own confidence; the amount basis is shown next to them.

**Continuing a trace.** A continuation follows only the share the earlier trace carried
(`seed_share`), keeps its earlier mixing (`mixed_in`) and records the earlier trace's seed
(`continued_from`) so exports can be followed back to it; the record does not change what
is traced. Continuing from an address on the way uses the largest transfer into it
(forward) or out of it (backward); the UI says when other transfers would be separate traces.

## 7. Golden cases

`crates/ct-trace/tests/golden/` holds fund flows documented by US government sources,
replayed offline from recorded chain data on every test run:

| Case | Document | What the trace must reproduce | Verified against the document |
|---|---|---|---|
| Colonial Pipeline (2021) | Seizure affidavit 3:21-mj-70945-LB, ¶¶ 28–33 | every hop of the affidavit's trail to the FBI's "Subject Address", amounts to within fees | Yes: each address ends with the suffix the (redacted) affidavit prints |
| Silk Road "Individual X" (2020) | Forfeiture complaint 3:20-cv-07811-VC, ¶¶ 15–17 | 69,370 BTC → the two 2012 recipient addresses (47,458 / 22,013 BTC) | Yes: full addresses and amounts verbatim |
| Bitfinex hack (2016/2022) | Statement of facts 1:22-mj-00022-RMM, ¶¶ 4–6 | stolen coins → the 2022 seizure wallet, through the thief's own consolidations | Partly: hack and seizure confirmed, addresses not named (regression test for the dormancy rule) |
| Lazarus exchange hack (2018): peel chain | Forfeiture complaint 1:20-cv-00606, ¶¶ 44–45, Attachment A | Address B's 3,800 BTC peel chain → the VCE5 and VCE6 accounts (Defendant Properties 68, 59) and Address F (1,800 BTC) | Partly: the two accounts are the complaint's addresses; B and F are matched on chain by amount and time |
| Lazarus exchange hack (2018): regathering | Same, ¶ 44 | a funding coin of the 80-address transfer reaches Address B (regathering rule, not a service sweep) | Partly: the transaction matches ¶44's description (80 addresses, 3,800 BTC, 11 July 2018) |

Account chains (`tests/golden/account/`, recorded with `chaintrail eth|tron trace …
--no-labels --record`; the runner counts the seed amount at the seed address forward):

| Case | Document | What the trace must reproduce | Verified against the document |
|---|---|---|---|
| Exchange 10 hack (2019), Ethereum USDT | Forfeiture complaint 1:20-cv-02396 (D.D.C.), ¶¶ 50, 59, Attachment A | 194,591.33 USDT → Defendant Property 170 → DP171 (194,491.33; 100 went elsewhere), then a busy wallet | Yes: full addresses in Attachment A |
| Exchange 3 hack (2019), Ethereum YEE token | Same complaint, ¶ 35 | 4,342,294.43 YEE → DP5 → DP6 (a busy exchange wallet) | Yes: full addresses in Attachment A |
| SDNY Tether seizure (2025), Tron USDT, backward | Verified complaint, US v. All USD Tether held in ten TRON addresses, ¶ 51c | 12.5M USDT into TVmYF… traced back: 9M of it from the TWzSi… "Entity A" address through a pass-through | Partly: the complaint prints address prefixes; the full address is matched on chain |
| Hamas donations (2025), Tron USDT | Seizure affidavit, ¶ 76 | TP36's 43,700.50 USDT → about 23,600 to Binance user 419517072 (TP37) and about 20,000 to Binance user 128863638, both found as deposit addresses of one busy wallet, gas-funded by one wallet; after the look-alike dust, at least 23,605.965029 USDT to TP37 whatever the rule | Partly: TP35–37 are the affidavit's addresses; the second deposit address is matched by amount and time |

The first real Ethereum run found that a seed transfer was counted twice (token lists give
no position in the block); the first real Tron runs found that one rate-limited reply could
lose every branch. Both are fixed and covered by tests.

Each case file quotes the document and states exactly what is and is not verified.

## 8. Known limits

- **Monero, shielded Zcash:** not traceable. The trace records the entry point.
- **Off-chain exchanges / instant swappers:** the link between deposit and withdrawal is
  inside the service. Matching by amount and time is reported as *probable* at best.
- **Tron token histories cost extra requests on the free APIs:** TronGrid's TRC-20 lists
  give no block numbers, so the heights of incoming transfers come from Tronscan's transfer
  list (50 a request, about 1 a second) and, where Tronscan does not list them, one lookup
  each (about 2 a second). A first trace through busy Tron addresses can still take a
  minute or more; the local cache makes repeats instant.
- **Account-chain balances the history does not show** (staking, rewards, Tether's
  destruction of frozen funds, which emits no transfer) appear as "Credited without a
  transfer" backward, or as a shortfall in the replay.
- **On-demand analysis:** clusters are built from what the trace touched, not from the
  whole chain, so they can be smaller than the true wallet. This under-merges (safe)
  rather than over-merges (dangerous).
