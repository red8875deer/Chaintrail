// Leads: where the traced funds ended up (or came from), largest first.
//
// Works on the trace model (lib/model.ts) for every chain. Amounts are shown in each lead's
// own asset; shares, the summary bar and the accounting use seed equivalents (for Bitcoin the
// same sats). Where Bitcoin and account traces differ (coins and outputs; assets, swaps and
// allocation rules), the difference is spelled out below.

import { type CSSProperties, type KeyboardEvent, useEffect, useMemo, useState } from "react";
import { formatShare, formatUnits, formatUtcDate, shareBasisPoints, shortId } from "../lib/format";
import { categoryName, leadKindName } from "../lib/meaning";
import { type MLead, type Trace, RULE_NAMES, allocationTag, assetKey, certainPart, isAllocated, isCertain } from "../lib/model";
import { continuationTrail, href } from "../lib/route";
import { Amount, Basis, Meter, categoryColor } from "./bits";

/** An exact amount in words: all 8 decimals for BTC (as before), every significant one else. */
export function exactText(t: Trace, amount: bigint, a: { symbol: string; decimals: number }): string {
  return `${formatUnits(amount, a.decimals, t.chain === "bitcoin" ? 8 : 2)} ${a.symbol}`;
}

/** "1 hop", "3 hops": Bitcoin hops are transactions, account hops are transfers. */
function hopsText(hops: number): string {
  if (hops === 0) return "at the start";
  return `${hops} hop${hops === 1 ? "" : "s"}`;
}

function LeadRow({
  trace,
  lead,
  index,
  selected,
  tabbable,
  onSelect,
  count,
}: {
  trace: Trace;
  lead: MLead;
  index: number;
  selected: boolean;
  /** The one row of the list reachable with Tab (arrow keys move within the list). */
  tabbable: boolean;
  onSelect: (i: number) => void;
  /** Standing for this many leads at one address (the amount is their total). */
  count?: number;
}) {
  const total = trace.seedAmount;
  const pct = Math.min(100, Number(shareBasisPoints(lead.equiv, total)) / 100);
  const swapped = assetKey(lead.asset) !== assetKey(trace.seedAsset);
  const colour =
    lead.kind.kind === "at_rest"
      ? "var(--n-at_rest)"
      : lead.kind.kind === "unexplored"
        ? "var(--n-unexplored)"
        : categoryColor(lead.category);
  const account = trace.chain !== "bitcoin";
  return (
    <li
      className="lead"
      role="option"
      aria-selected={selected}
      aria-label={`${lead.title}: ${exactText(trace, lead.amount, lead.asset)}, ${formatShare(lead.equiv, total)}${lead.address ? `, ${shortId(lead.address)}` : ""}`}
      data-lead={index}
      tabIndex={tabbable ? 0 : -1}
      onClick={() => onSelect(index)}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          onSelect(index);
        }
      }}
    >
      <div className="lead-top">
        <span className="lead-title">
          <span className="swatch" style={{ background: colour }} />
          {lead.title}
          {count !== undefined && (
            <span className="muted small">
              {" "}
              · {count} {account ? "leads" : "coins"}, total
            </span>
          )}
        </span>
      </div>
      {(lead.address || lead.txid) && (
        <div className="lead-where" title={lead.address ?? lead.txid ?? ""}>
          {lead.address ? lead.address : `transaction ${shortId(lead.txid ?? "")}`}
        </div>
      )}
      <div className="lead-top">
        <Amount units={lead.amount} asset={lead.asset} />
        <span className="muted small">{formatShare(lead.equiv, total)}</span>
      </div>
      {swapped && (
        <div className="small muted">
          After a swap: stands for <Amount units={lead.equiv} asset={trace.seedAsset} /> of the traced amount
        </div>
      )}
      <div className="share" aria-hidden="true">
        <b style={{ width: `${Math.max(pct, 0.5)}%` }} />
      </div>
      <div className="lead-meta">
        <span>{leadKindName(lead.kind, trace.chain)}</span>
        {lead.category && <span>{categoryName(lead.category)}</span>}
        <Meter confidence={lead.confidence} />
        <Basis claim={lead.claim} />
        {isAllocated(trace, lead) && (
          <span
            className="tag-allocated"
            title={
              trace.chain === "bitcoin"
                ? `The traced funds were mixed with other funds in transaction ${lead.mixed_in}: this amount is their pro-rata share, not an on-chain fact.`
                : trace.rule === "poison"
                  ? "Poison rule: every payment made while traced funds were held counts as fully traced. This amount is an upper bound, not an on-chain fact."
                  : `The traced funds were mixed with other funds${lead.mixed_in ? ` (or swapped) in transaction ${lead.mixed_in}` : ""}: this amount is their share under the ${RULE_NAMES[trace.rule]} rule, not an on-chain fact.`
            }
          >
            {allocationTag(trace)}
          </span>
        )}
        {trace.chain !== "bitcoin" && certainPart(lead) !== null && (
          <span
            className="small muted"
            title="Whatever the allocation rule, at least this much of the amount is traced funds: the other funds the address held could not have covered more of it."
          >
            at least {formatUnits(certainPart(lead)!, lead.asset.decimals)} {lead.asset.symbol} certain
          </span>
        )}
        {trace.chain !== "bitcoin" && lead.mixed_in && isCertain(lead) && (
          <span
            className="small muted"
            title={`Other funds reached the address in or after transaction ${lead.mixed_in}, but too little to replace any of the traced funds (e.g. dust from a look-alike address): the amount is an on-chain fact under every rule.`}
          >
            fact whatever the rule
          </span>
        )}
        <span title={account ? "Transfers between the start of the trace and this lead" : "Transactions between the start of the trace and this lead"}>
          {hopsText(lead.hops)}
        </span>
        {lead.first_time !== null && <span>{formatUtcDate(lead.first_time)}</span>}
      </div>
    </li>
  );
}

/** Something that can be grouped: a lead (Bitcoin view or model) with its amount. */
interface Groupable<A> {
  title: string;
  address: { value: string } | string | null;
  amount: A;
  asset?: { contract: string | null };
}

/** Leads with the same outcome at the same address (coins of one wallet stopped at the hop
 * limit, say): one row with the total, its members listed on request. Account leads are also
 * kept apart by asset (an exchange reached in ETH and in USDT is two rows). */
export interface LeadGroup<L, A> {
  key: string;
  members: { lead: L; index: number }[];
  amount: A;
}

export function groupLeads<A extends number | bigint, L extends Groupable<A>>(list: { lead: L; index: number }[]): LeadGroup<L, A>[] {
  const by = new Map<string, LeadGroup<L, A>>();
  const out: LeadGroup<L, A>[] = [];
  for (const x of list) {
    const a = x.lead.address;
    const where = a === null ? null : typeof a === "string" ? a : a.value;
    const key = where ? `${x.lead.title}|${where}|${x.lead.asset?.contract ?? ""}` : `#${x.index}`;
    let g = by.get(key);
    if (!g) {
      g = { key, members: [], amount: (typeof x.lead.amount === "bigint" ? 0n : 0) as A };
      by.set(key, g);
      out.push(g);
    }
    g.members.push(x);
    g.amount = ((g.amount as number) + (x.lead.amount as number)) as A;
  }
  return out;
}

function LeadList({
  trace,
  groups,
  label,
  selectedLead,
  onSelect,
  onClear,
  style,
}: {
  trace: Trace;
  groups: LeadGroup<MLead, bigint>[];
  label: string;
  selectedLead: number | null;
  onSelect: (i: number) => void;
  onClear?: () => void;
  style?: CSSProperties;
}) {
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
  useEffect(() => setOpen(new Set()), [groups]);
  const all = groups.flatMap((g) => g.members);
  const selectedHere = all.some((x) => x.index === selectedLead);
  const account = trace.chain !== "bitcoin";
  let first = true;
  const tab = (i: number) => {
    const t = selectedHere ? selectedLead === i : first;
    first = false;
    return t;
  };
  return (
    <ul className="leads" role="listbox" aria-label={label} style={style} onKeyDown={listKeys(onSelect, onClear)}>
      {groups.map((g) => {
        if (g.members.length === 1) {
          const { lead, index } = g.members[0]!;
          return (
            <LeadRow
              key={index}
              trace={trace}
              lead={lead}
              index={index}
              selected={selectedLead === index}
              tabbable={tab(index)}
              onSelect={onSelect}
            />
          );
        }
        // The group row stands for its largest member; the members open under it.
        const head = g.members.reduce((a, b) => (b.lead.equiv > a.lead.equiv ? b : a));
        const equiv = g.members.reduce((s, x) => s + x.lead.equiv, 0n);
        const expanded = open.has(g.key) || g.members.some((x) => x.index === selectedLead && x !== head);
        return (
          <li key={g.key} className="lead-group" role="presentation">
            <ul role="presentation">
              <LeadRow
                trace={trace}
                lead={{ ...head.lead, amount: g.amount, equiv }}
                index={head.index}
                selected={selectedLead === head.index}
                tabbable={tab(head.index)}
                onSelect={onSelect}
                count={g.members.length}
              />
            </ul>
            <button
              type="button"
              className="linklike small group-coins"
              aria-expanded={expanded}
              onClick={() =>
                setOpen((cur) => {
                  const n = new Set(cur);
                  if (n.has(g.key)) n.delete(g.key);
                  else n.add(g.key);
                  return n;
                })
              }
            >
              {expanded ? "Hide" : "Show"} the {g.members.length} {account ? "leads" : "coins"}
            </button>
            {expanded && (
              <ul role="presentation" className="group-members">
                {g.members.map(({ lead, index }) => (
                  <LeadRow
                    key={index}
                    trace={trace}
                    lead={lead}
                    index={index}
                    selected={selectedLead === index}
                    tabbable={false}
                    onSelect={onSelect}
                  />
                ))}
              </ul>
            )}
          </li>
        );
      })}
    </ul>
  );
}

/** One slice of the result: an endpoint category, funds at rest, not followed, or fees. */
interface Bucket {
  key: string;
  name: string;
  colour: string;
  /** Seed equivalent. */
  amount: bigint;
  leads: number;
}

export function bucketOf(lead: { kind: MLead["kind"]; category: MLead["category"] }): string {
  return lead.kind.kind === "endpoint" ? `cat:${lead.category ?? "unknown_service"}` : lead.kind.kind;
}

function buckets(t: Trace): Bucket[] {
  const map = new Map<string, Bucket>();
  for (const l of t.leads) {
    const key = bucketOf(l);
    const b =
      map.get(key) ??
      map
        .set(key, {
          key,
          name:
            l.kind.kind === "endpoint"
              ? categoryName(l.category ?? "unknown_service")
              : l.kind.kind === "at_rest"
                ? t.chain === "bitcoin"
                  ? "At rest (unspent)"
                  : "At rest (still held)"
                : l.kind.kind === "mined"
                  ? t.chain === "bitcoin"
                    ? "Mined"
                    : "Newly issued or credited"
                  : l.kind.kind === "burned"
                    ? "Destroyed (burned)"
                    : "Not followed",
          colour:
            l.kind.kind === "at_rest"
              ? "var(--n-at_rest)"
              : l.kind.kind === "unexplored"
                ? "var(--n-unexplored)"
                : categoryColor(l.category),
          amount: 0n,
          leads: 0,
        })
        .get(key)!;
    b.amount += l.equiv;
    b.leads += 1;
  }
  const order = (b: Bucket) => (b.key.startsWith("cat:") ? 0 : b.key === "mined" ? 1 : b.key === "at_rest" ? 2 : 3);
  const list = [...map.values()].sort((a, b) => order(a) - order(b) || (b.amount > a.amount ? 1 : b.amount < a.amount ? -1 : 0));
  if (t.belowThreshold > 0n)
    list.push({
      key: "small",
      name: "Small branches not followed",
      colour: "repeating-linear-gradient(135deg, var(--rule) 0 3px, var(--surface-2) 3px 6px)",
      amount: t.belowThreshold,
      leads: 0,
    });
  if (t.fees > 0n) list.push({ key: "fees", name: "Fees", colour: "var(--rule)", amount: t.fees, leads: 0 });
  return list;
}

/** Where the traced amount went, by kind of endpoint, at a glance; rows filter the leads. */
function Exposure({
  trace,
  filter,
  onFilter,
  onLowerMinimum,
}: {
  trace: Trace;
  filter: string | null;
  onFilter: (key: string | null) => void;
  onLowerMinimum?: () => void;
}) {
  const total = trace.seedAmount;
  const list = buckets(trace);
  return (
    <section aria-label="Summary" className="exposure">
      <div className="exposure-bar" aria-hidden="true">
        {list.map((b) => (
          <span
            key={b.key}
            title={`${b.name}: ${formatShare(b.amount, total)}`}
            style={{
              // Tiny parts stay visible; the bar as a whole never exceeds its width.
              flex: `${Math.max(Number(shareBasisPoints(b.amount, total)), 60)} 1 0`,
              background: b.colour,
            }}
          />
        ))}
      </div>
      <ul className="exposure-list">
        {list.map((b) => (
          <li key={b.key}>
            <button
              type="button"
              className="exposure-row"
              aria-pressed={filter === b.key}
              disabled={b.key === "fees" || b.key === "small"}
              title={
                b.key === "fees"
                  ? "Not a lead: paid as transaction fees"
                  : b.key === "small"
                    ? `Not a lead: branches under the minimum of ${exactText(trace, trace.minAmount, trace.seedAsset)} were not followed`
                    : "Show only these leads"
              }
              onClick={() => onFilter(filter === b.key ? null : b.key)}
            >
              <span className="swatch" style={{ background: b.colour }} />
              <span className="exposure-name">
                {b.name}
                {b.leads > 0 && <span className="muted small"> · {b.leads} lead{b.leads === 1 ? "" : "s"}</span>}
              </span>
              <span className="exposure-amount">
                <Amount units={b.amount} asset={trace.seedAsset} />
              </span>
              <span className="muted small exposure-share">{formatShare(b.amount, total)}</span>
            </button>
          </li>
        ))}
      </ul>
      {trace.chain !== "bitcoin" && trace.leads.some((l) => assetKey(l.asset) !== assetKey(trace.seedAsset)) && (
        <p className="small muted">
          Amounts here are in {trace.seedAsset.symbol}: leads reached after a swap count with the share of the traced{" "}
          {trace.seedAsset.symbol} they stand for.
        </p>
      )}
      <PassedThrough trace={trace} />
      <SmallBranches trace={trace} />
      {onLowerMinimum && Number(shareBasisPoints(trace.belowThreshold, total)) >= SMALL_BRANCHES_WARN_BP && (
        <p className="callout small">
          {formatShare(trace.belowThreshold, total)} of the traced amount went into branches smaller than{" "}
          <Amount units={trace.minAmount} asset={trace.seedAsset} />, which were not followed.{" "}
          <button type="button" className="btn subtle" onClick={onLowerMinimum}>
            Follow smaller branches
          </button>
        </p>
      )}
    </section>
  );
}

/** Labelled addresses the funds went through (the trace went on): indirect exposure, with
 * the traced amount that passed there. Names come from third-party labels. */
function PassedThrough({ trace }: { trace: Trace }) {
  const rows = trace.labelsSeen
    .map((l) => {
      // An address can be drawn once per asset (account chains): add them up.
      const nodes = trace.graph.nodes.filter((x) => x.address === l.address);
      const amount = nodes.reduce((s, n) => s + (n.equivIn > n.equivOut ? n.equivIn : n.equivOut), 0n);
      return { l, amount };
    })
    .filter((x) => x.amount > 0n)
    .sort((a, b) => (b.amount > a.amount ? 1 : b.amount < a.amount ? -1 : 0));
  if (rows.length === 0) return null;
  const sanctioned = rows.filter((x) => x.l.category === "sanctioned");
  return (
    <div className="passed-through">
      {sanctioned.length > 0 && (
        <p className="callout small" role="note">
          Sanctions exposure: the funds {trace.direction === "forward" ? "passed through" : "came through"}{" "}
          {sanctioned.length === 1 ? "an address" : `${sanctioned.length} addresses`} on a sanctions list (
          {sanctioned
            .slice(0, 2)
            .map((x) => x.l.entity)
            .join(", ")}
          ). The trace followed the funds on through them; dealing with these addresses may be prohibited.
        </p>
      )}
      <p className="small muted">{trace.direction === "forward" ? "Passed through" : "Came through"} labelled addresses:</p>
      <ul className="exposure-list">
        {rows.slice(0, 5).map(({ l, amount }) => (
          <li key={l.address} className="exposure-row static" title={l.address}>
            <span className="swatch" style={{ background: categoryColor(l.category) }} />
            <span className="exposure-name">
              {l.entity || categoryName(l.category)}
              <span className="muted small"> · {categoryName(l.category)}</span> <Basis claim={l.claim} />
            </span>
            <span className="exposure-amount">
              <Amount units={amount} asset={trace.seedAsset} />
            </span>
            <span className="muted small exposure-share">{formatShare(amount, trace.seedAmount)}</span>
          </li>
        ))}
      </ul>
    </div>
  );
}

/** The largest branches under the minimum. Bitcoin: each coin with a link to trace it on its
 * own. Account chains: listed with their transaction; no link, because the report does not
 * say whether a small branch was already mixed (a new trace could then show an allocation as
 * an on-chain fact). */
function SmallBranches({ trace }: { trace: Trace }) {
  const account = trace.chain !== "bitcoin";
  const list = trace.smallBranches.filter((b) => account || b.vout !== null);
  if (list.length === 0) return null;
  const inSeedAsset = list.filter((b) => assetKey(b.asset) === assetKey(trace.seedAsset));
  const listed = inSeedAsset.reduce((s, b) => s + b.amount, 0n);
  return (
    <details className="small-branches">
      <summary className="small">
        {inSeedAsset.length === list.length && listed < trace.belowThreshold
          ? `The ${list.length} largest small branches (${formatShare(listed, trace.belowThreshold)} of their amount)`
          : `Small branches (${list.length})`}
      </summary>
      <ul className="evidence">
        {list.map((b) => (
          <li key={`${b.txid}:${b.vout ?? b.address}`}>
            <Amount units={b.amount} asset={b.asset} />{" "}
            <span className="muted small">
              {b.address ? shortId(b.address) : `${shortId(b.txid)}:${b.vout}`} · hop {b.hop}
            </span>{" "}
            {trace.source.kind === "bitcoin" ? (
              <a
                className="small"
                href={href({
                  page: "trace",
                  params: {
                    txid: b.txid,
                    vout: b.vout!,
                    direction: trace.direction,
                    share: Number(b.amount),
                    mixed: b.mixed_in ?? undefined,
                    from: continuationTrail(trace.source.view.report),
                    run: true,
                  },
                })}
              >
                Trace
              </a>
            ) : (
              <a className="small mono" href={href({ page: "atx", chain: trace.chain as "ethereum" | "tron", hash: b.txid })}>
                {shortId(b.txid)}
              </a>
            )}
          </li>
        ))}
      </ul>
      {account && (
        <p className="small muted">
          To follow one of these, open its transaction and trace that transfer. Whether it was already mixed with other
          funds is not recorded for small branches, so check the earlier trace before relying on its amounts.
        </p>
      )}
    </details>
  );
}

/** Above this share of the seed in unfollowed small branches, offer a re-run with a lower minimum. */
const SMALL_BRANCHES_WARN_BP = 500;

/** Arrow keys, Home and End move through a list of leads and select (one Tab stop). */
function listKeys(onSelect: (i: number) => void, onClear?: () => void) {
  return (e: KeyboardEvent<HTMLUListElement>) => {
    if (e.key === "Escape" && onClear) {
      e.preventDefault();
      onClear();
      return;
    }
    const items = [...e.currentTarget.querySelectorAll<HTMLLIElement>("li[data-lead]")];
    const at = items.indexOf(document.activeElement as HTMLLIElement);
    const to =
      e.key === "ArrowDown" ? at + 1 : e.key === "ArrowUp" ? at - 1 : e.key === "Home" ? 0 : e.key === "End" ? items.length - 1 : null;
    if (to === null || items.length === 0) return;
    e.preventDefault();
    const next = items[Math.max(0, Math.min(items.length - 1, to))]!;
    next.focus();
    onSelect(Number(next.dataset.lead));
  };
}

/** Leads + fees + small branches = the traced amount (seed equivalents for account chains). */
function Accounting({ trace }: { trace: Trace }) {
  const leadsTotal = trace.leads.reduce((s, l) => s + l.equiv, 0n);
  const sum = leadsTotal + trace.fees + trace.belowThreshold - trace.overAllocated;
  const a = trace.seedAsset;
  const account = trace.chain !== "bitcoin";
  const poison = account && trace.rule === "poison";
  return (
    <section className="accounting" aria-label="Accounting">
      <div className="row">
        <span>Leads</span>
        <Amount units={leadsTotal} asset={a} />
      </div>
      <div className="row">
        <span>Fees</span>
        <Amount units={trace.fees} asset={a} />
      </div>
      <div className="row">
        <span>Small branches not followed</span>
        <Amount units={trace.belowThreshold} asset={a} />
      </div>
      {trace.overAllocated > 0n && (
        <div className="row" title="A branch already followed got slightly less on a later replay of its address; the difference is counted twice above and taken off here">
          <span>Counted twice (replay corrections)</span>
          <Amount units={-trace.overAllocated} asset={a} />
        </div>
      )}
      <div className="row total">
        <span>Traced amount</span>
        <Amount units={sum} asset={a} />
      </div>
      {account ? (
        <p className="muted small">
          In {a.symbol}
          {trace.leads.some((l) => assetKey(l.asset) !== assetKey(a)) ? " equivalents: leads after a swap count with the share of the traced amount they stand for" : ""}
          . Fees are the traced part of the fees paid on the way.{" "}
          {poison
            ? "Under the Poison rule the lead amounts are upper bounds (every payment made while traced funds were held counts in full): their totals in each asset can exceed the traced amount. This line splits the traced amount over them so it still adds up."
            : `Where traced funds were mixed with other funds, amounts follow the ${RULE_NAMES[trace.rule]} rule.`}
        </p>
      ) : (
        <p className="muted small">Every satoshi is accounted for. Mixed funds are split in proportion to value (pro-rata).</p>
      )}
    </section>
  );
}

export function LeadsPanel({
  trace,
  selectedLead,
  onSelectLead,
  onClearLead,
  onGoToStart,
  onLowerMinimum,
}: {
  trace: Trace;
  selectedLead: number | null;
  onSelectLead: (i: number) => void;
  /** Esc in the list: no lead selected. */
  onClearLead?: () => void;
  /** Show the start of the trace on the graph. */
  onGoToStart?: () => void;
  /** Trace again with a lower minimum branch size. */
  onLowerMinimum?: () => void;
}) {
  const t = trace;
  const [showOpen, setShowOpen] = useState(false);
  const [filter, setFilter] = useState<string | null>(null);
  useEffect(() => setFilter(null), [t]);
  const indexed = t.leads.map((lead, index) => ({ lead, index })).filter((x) => filter === null || bucketOf(x.lead) === filter);
  const found = indexed.filter((x) => x.lead.kind.kind !== "unexplored");
  const open = indexed.filter((x) => x.lead.kind.kind === "unexplored");
  const openTotal = open.reduce((s, x) => s + x.lead.equiv, 0n);
  // Recomputed only when the leads shown change (a group's opened members stay open).
  const foundGroups = useMemo(() => groupLeads<bigint, MLead>(found), [t, filter]);
  const openGroups = useMemo(() => groupLeads<bigint, MLead>(open), [t, filter]);
  // With no endpoint reached, the branches not followed are the result: show them.
  useEffect(() => setShowOpen(found.length === 0), [t, found.length]);
  useEffect(() => {
    if (filter === "unexplored") setShowOpen(true);
  }, [filter]);
  // Keep a selected branch visible.
  useEffect(() => {
    if (selectedLead !== null && t.leads[selectedLead]?.kind.kind === "unexplored") setShowOpen(true);
  }, [selectedLead, t.leads]);
  const forward = t.direction === "forward";
  const account = t.chain !== "bitcoin";
  const btc = t.source.kind === "bitcoin" ? t.source.view.report : null;
  const acct = t.source.kind === "account" ? t.source.view.report : null;

  return (
    <>
      <section aria-label="Traced amount">
        <p className="muted small">{forward ? "Traced forward from" : "Traced back from"}</p>
        <p className="summary-amount">
          <Amount units={t.seedAmount} asset={t.seedAsset} />
        </p>
        {t.config.seedShare !== null &&
          (btc ? (
            <p className="small">
              of <Amount units={btc.seed_outputs.reduce((s, o) => s + BigInt(o.amount), 0n)} asset={t.seedAsset} /> in this
              output: continued from an earlier trace, following only its share. Percentages below are of this amount, not
              of the earlier trace's.
            </p>
          ) : (
            <p className="small">
              Continued from an earlier trace, following only its share of this transfer. Percentages below are of this
              amount, not of the earlier trace's.
            </p>
          ))}
        {onGoToStart ? (
          <button type="button" className="linklike small mono" title={`${t.seed}: show on the graph`} onClick={onGoToStart}>
            {t.seed.length > 40 ? `${t.seed.slice(0, 18)}…${t.seed.slice(-18)}` : t.seed}
          </button>
        ) : (
          <p className="muted small mono" title={t.seed}>
            {t.seed.length > 40 ? `${t.seed.slice(0, 18)}…${t.seed.slice(-18)}` : t.seed}
          </p>
        )}
        {account && (
          <p className="small muted">
            Allocation: <strong>{RULE_NAMES[t.rule]}</strong>
            {t.rule === "pro_rata" ? " (default)" : ""}
          </p>
        )}
      </section>

      {account && t.rule === "poison" && (
        <p className="upper-bound" role="note">
          <strong>Upper bound.</strong> Under the Poison rule every payment made while traced funds were held counts as
          fully traced, so the amounts below can add up to more than the traced amount. Use this to find every place the
          funds could have gone, not to state how much went there.
        </p>
      )}

      <Exposure trace={t} filter={filter} onFilter={setFilter} onLowerMinimum={onLowerMinimum} />

      <section aria-label="Leads">
        <h2 style={{ marginBottom: 8 }}>{forward ? "Where the funds ended up" : "Where the funds came from"}</h2>
        {filter !== null && (
          <p className="small">
            Showing one kind only.{" "}
            <button type="button" className="btn subtle" onClick={() => setFilter(null)}>
              Show all leads
            </button>
          </p>
        )}
        {found.length === 0 && filter === null && open.length > 0 && (
          <p className="muted small">
            No endpoint was reached within the limits. Raise the hop or {account ? "address" : "transaction"} limits, or
            continue one of the branches below.
          </p>
        )}
        {t.leads.length === 0 && (
          <p className="muted small">
            Nothing to follow: all of the traced amount went to fees or to branches smaller than the minimum of{" "}
            <Amount units={t.minAmount} asset={t.seedAsset} /> (see the accounting below). Lower the minimum under "Limits
            and options" to follow small amounts.
          </p>
        )}
        <LeadList
          trace={t}
          groups={foundGroups}
          label="Leads"
          selectedLead={selectedLead}
          onSelect={onSelectLead}
          onClear={onClearLead}
        />
      </section>

      {open.length > 0 && (
        <section aria-label="Not followed">
          <button type="button" className="btn group-toggle" aria-expanded={showOpen} onClick={() => setShowOpen((v) => !v)}>
            <span>
              Not followed: {open.length} branch{open.length === 1 ? "" : "es"}
              {openGroups.length < open.length && ` at ${openGroups.length} places`}
            </span>
            <span>
              <Amount units={openTotal} asset={t.seedAsset} />{" "}
              <span className="muted small">{formatShare(openTotal, t.seedAmount)}</span>
            </span>
          </button>
          {showOpen && (
            <LeadList
              trace={t}
              groups={openGroups}
              label="Branches not followed"
              selectedLead={selectedLead}
              onSelect={onSelectLead}
              onClear={onClearLead}
              style={{ marginTop: 6 }}
            />
          )}
        </section>
      )}

      <Accounting trace={t} />

      {t.labelsSeen.length > 0 && (
        <section aria-label="Labelled addresses passed through">
          <h3 style={{ marginBottom: 6 }}>Labelled addresses passed through</h3>
          <p className="muted small" style={{ marginBottom: 6 }}>
            The trace went on past these: wallets of perpetrators and individuals are followed through, and other labels
            here were too weak to stop it.
          </p>
          <ul className="leads">
            {t.labelsSeen.map((l) => (
              <li key={l.address} className="small">
                <span className="mono">{l.address}</span>
                <br />
                {l.entity} ({categoryName(l.category)}) <Basis claim={l.claim} />
              </li>
            ))}
          </ul>
        </section>
      )}

      {btc && (
        <p className="muted small">
          Examined {btc.stats.txs_examined} transactions and checked {btc.stats.addresses_checked} addresses.
          {btc.stats.budget_exhausted && " The transaction budget ran out; raise it to go further."}
          {(btc.stats.address_checks_failed ?? 0) > 0 &&
            ` ${btc.stats.address_checks_failed} address check${btc.stats.address_checks_failed === 1 ? "" : "s"} failed (data source error): those branches are listed as not followed; try again later.`}
          {(btc.stats.address_checks_skipped ?? 0) > 0 &&
            ` ${btc.stats.address_checks_skipped} address checks were skipped (their budget was used up): only labels were used there.`}
        </p>
      )}
      {acct && (
        <p className="muted small">
          Read the histories of {acct.stats.histories} address{acct.stats.histories === 1 ? "" : "es"} ({acct.stats.requests}{" "}
          requests) and checked {acct.stats.addresses_checked} addresses
          {acct.stats.swaps > 0 ? `; ${acct.stats.swaps} swap${acct.stats.swaps === 1 ? "" : "s"} decoded` : ""}.
          {acct.stats.budget_exhausted && " The address budget ran out; raise “Max addresses” to go further."}
          {acct.stats.shortfalls > 0 &&
            ` ${acct.stats.shortfalls} time${acct.stats.shortfalls === 1 ? "" : "s"} an address paid out more than its history shows it received (rewards, withdrawals or other credits that are not transfers): those amounts count as other funds, and amounts from there are allocations.`}
        </p>
      )}
    </>
  );
}
