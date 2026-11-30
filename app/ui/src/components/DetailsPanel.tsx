// Details of the selected node, edge or lead, with every claim explained in plain words.
//
// Works on the trace model for every chain. Bitcoin-only parts (coins and outputs, the
// records and freeze blocks that look transactions up) and account-only parts (assets,
// swaps, allocation rules, transfers as on chain) are chosen by `trace.source.kind`.

import { useEffect, useRef } from "react";
import type { AccountChain, Claim } from "../api/types";
import { formatShare, formatUnitsShort, formatUtc, shortId } from "../lib/format";
import { type Display, edgeById, isGroupId, leadPath, nodeById, nodeForLead } from "../lib/graph";
import { categoryName, describeClaim, leadKindExplanation, leadKindName, roleText } from "../lib/meaning";
import {
  type MEdge,
  type MLead,
  type MNode,
  type Trace,
  RULE_NAMES,
  addressHref,
  allocationTag,
  assetKey,
  certainPart,
  groupByAsset,
  isAllocated,
  isCertain,
  seedOutputTime,
  txHref,
} from "../lib/model";
import { type Route, continuationTrail, href } from "../lib/route";
import { AccountFreezeBlock, AccountRequestBlock } from "./AccountBlocks";
import { Amount, Basis, CategoryTag, Id, Meter } from "./bits";
import { ItemNote } from "./CaseNotes";
import { FreezeBlock } from "./FreezeBlock";
import { RequestBlock, useOnChainAmount } from "./RequestBlock";
import type { Selection } from "./GraphCanvas";

function ClaimExplained({ claim }: { claim: Claim }) {
  const t = describeClaim(claim);
  return (
    <div>
      <p className="small">
        <Basis claim={claim} /> {t.headline}
      </p>
      {t.evidence.length > 0 && (
        <ul className="evidence">
          {t.evidence.map((e, i) => (
            <li key={i}>{e}</li>
          ))}
        </ul>
      )}
      {t.url && (
        <p className="small" style={{ marginTop: 4 }}>
          Source:{" "}
          {/^https?:\/\//.test(t.url) ? (
            <a href={t.url} target="_blank" rel="noreferrer noopener">
              {t.url}
            </a>
          ) : (
            t.url
          )}
          {t.asOf && <span className="muted"> (as of {t.asOf})</span>}
        </p>
      )}
    </div>
  );
}

/** Compact amounts in their assets: "1.20 ETH", "1.20 ETH + 300.00 USDT". */
function shortAmounts(xs: { asset: { symbol: string; decimals: number; contract: string | null }; amount: bigint }[]): string {
  return groupByAsset(xs)
    .map((x) => `${formatUnitsShort(x.amount, x.asset.decimals)} ${x.asset.symbol}`)
    .join(" + ");
}

type Next = { route: Route; label: string; caution?: string };

/** Where to continue the trace from a node. The new trace follows only the share of the
 * funds this trace followed there (not the whole output or transfer) and keeps any earlier
 * mixing, so its amounts stay comparable with this one. */
export function nextTrace(t: Trace, node: MNode, lead: MLead | undefined): Next | null {
  return t.source.kind === "bitcoin" ? nextBitcoin(t, node, lead) : nextAccount(t, node, lead);
}

function nextBitcoin(t: Trace, node: MNode, lead: MLead | undefined): Next | null {
  if (t.source.kind !== "bitcoin") return null;
  const r = t.source.view.report;
  const forward = t.direction === "forward";
  const again = forward ? "Trace onward from here" : "Trace further back";
  const sats = (x: bigint) => Number(x);
  if (lead) {
    const k = lead.kind.kind;
    // At rest: nothing moved. Mined: the origin. Mixer: following through is unreliable.
    if (k === "at_rest" || k === "mined" || k === "burned" || lead.category === "mixer") return null;
    if (k === "unexplored" && lead.txid && lead.vout !== null && lead.vout !== undefined) {
      return {
        label: again,
        route: {
          page: "trace",
          params: {
            txid: lead.txid,
            vout: lead.vout,
            direction: t.direction,
            share: sats(lead.amount),
            mixed: lead.mixed_in ?? undefined,
            from: continuationTrail(r),
            run: true,
          },
        },
      };
    }
    if (k === "endpoint") {
      // Backward, an endpoint is where the funds came from: the end of the trail.
      if (!forward || !node.address) return null;
      // One deposit transaction: the traced funds it paid to the address (all routes in
      // that transaction), with that deposit's own mixing, not the lead's total.
      const deposits = new Map<string, bigint>();
      for (const f of t.flows) if (f.to === node.address) deposits.set(f.txid, (deposits.get(f.txid) ?? 0n) + f.amount);
      const [txid, share] = [...deposits].sort((a, b) => (b[1] > a[1] ? 1 : b[1] < a[1] ? -1 : 0))[0] ?? [];
      if (!txid || !share) return null;
      const flows = t.flows.filter((f) => f.txid === txid && f.to === node.address);
      const others = deposits.size - 1;
      return {
        label: "Trace onward through this service",
        caution:
          (lead.category === "sanctioned"
            ? "A sanctioned service: check legal and reporting obligations before acting on these funds. "
            : "") +
          "A service pools many customers' funds: after a deposit, which payments carry these funds is an allocation, not a link. Records from the service are more reliable." +
          (others > 0
            ? ` This follows the largest deposit (transaction ${shortId(txid)}); the ${others} other${others === 1 ? "" : "s"} would be separate traces.`
            : ""),
        route: {
          page: "trace",
          params: {
            txid,
            to: node.address,
            direction: "forward",
            share: sats(share),
            // That deposit's own mixing; the service's own spends then mix (the engine marks it).
            mixed: flows.find((f) => f.mixed_in)?.mixed_in ?? undefined,
            from: continuationTrail(r),
            run: true,
          },
        },
      };
    }
  }
  if (!node.address) return null;
  // An address on the way: continue from the largest transfer into it (forward) or out of
  // it (backward), with that transfer's traced amount.
  const edges = t.graph.edges
    .filter((e) => e.source !== e.target && (forward ? e.target === node.id : e.source === node.id))
    .sort((a, b) => (b.equiv > a.equiv ? 1 : b.equiv < a.equiv ? -1 : 0));
  const edge = edges[0];
  if (!edge) return null;
  const others = new Set(edges.map((e) => e.txid)).size - 1;
  const caution =
    others > 0
      ? `Continues from the largest transfer ${forward ? "into" : "out of"} this address (transaction ${shortId(edge.txid)}) only; the ${others} other${others === 1 ? "" : "s"} would be separate traces.`
      : undefined;
  const flows = t.flows.filter((f) => f.txid === edge.txid && (forward ? f.to === node.address : f.from === node.address));
  if (forward) {
    // Everything this transaction's traced funds paid to the address (all its outputs
    // there), so an output traced in full is continued in full.
    return {
      label: again,
      caution,
      route: {
        page: "trace",
        params: {
          txid: edge.txid,
          to: node.address,
          direction: "forward",
          share: sats(flows.reduce((sum, f) => sum + f.amount, 0n) || edge.amount),
          mixed: flows.find((f) => f.mixed_in)?.mixed_in ?? undefined,
          from: continuationTrail(r),
          run: true,
        },
      },
    };
  }
  // Backward: one coin the address spent in that transaction, with that coin's own share
  // (the address may have spent several coins there).
  const coins = new Map<string, bigint>();
  for (const f of flows) if (f.from_coin) coins.set(f.from_coin, (coins.get(f.from_coin) ?? 0n) + f.amount);
  const [coinRef, coinShare] = [...coins].sort((a, b) => (b[1] > a[1] ? 1 : b[1] < a[1] ? -1 : 0))[0] ?? [];
  const coin = coinRef?.split(":");
  if (!coin || coin.length !== 2 || !coinShare) return null;
  const moreCoins = coins.size - 1;
  return {
    label: again,
    caution:
      [caution, moreCoins > 0 ? `Follows the largest of the ${coins.size} coins this address spent there.` : null]
        .filter(Boolean)
        .join(" ") || undefined,
    route: {
      page: "trace",
      params: {
        txid: coin[0]!,
        vout: Number(coin[1]),
        direction: "backward",
        share: sats(coinShare),
        mixed: flows.find((f) => f.from_coin === coinRef && f.mixed_in)?.mixed_in ?? undefined,
        from: continuationTrail(r),
        run: true,
      },
    },
  };
}

/**
 * Account chains: a continuation starts from one transfer (transaction, recipient, asset)
 * with the traced part of it as its share, the trace's rule, and the earlier mixing.
 */
function nextAccount(t: Trace, node: MNode, lead: MLead | undefined): Next | null {
  if (t.source.kind !== "account" || t.chain === "bitcoin") return null;
  const chain: AccountChain = t.chain;
  const r = t.source.view.report;
  const forward = t.direction === "forward";
  const again = forward ? "Trace onward from here" : "Trace further back";
  const trail = continuationTrail(r);
  const rule = t.rule === "pro_rata" ? undefined : t.rule;
  // A continuation always carries its share: without one the new trace would follow the
  // whole transfer, more than this trace followed there. Nothing traced: nothing to continue.
  const seed = (hash: string, to: string, token: string | null, share: bigint, mixed: string | null, direction = t.direction): Route | null =>
    share > 0n
      ? {
          page: "atrace",
          chain,
          params: {
            chain,
            hash,
            to,
            token: token ?? undefined,
            direction,
            rule,
            share: share.toString(),
            mixed: mixed ?? undefined,
            from: trail,
            run: true,
          },
        }
      : null;
  const next = (n: Omit<Next, "route"> & { route: Route | null }): Next | null => (n.route ? { ...n, route: n.route } : null);
  if (node.kind === "swap" || !node.address || !node.asset) return null;
  const a = node.asset;
  const same = (f: { asset: { contract: string | null } }) => assetKey(f.asset) === assetKey(a);
  if (lead) {
    const k = lead.kind.kind;
    if (k === "at_rest" || k === "mined" || k === "burned" || lead.category === "mixer") return null;
    // Funds sent to a contract are pooled by it: there is nothing to follow.
    if (/^Sent to a contract/.test(lead.title)) return null;
    if (k === "unexplored" && lead.txid) {
      if (forward) {
        const flows = t.flows.filter((f) => f.txid === lead.txid && f.to === node.address && same(f));
        const traced = flows.reduce((s, f) => s + f.amount, 0n);
        const share = traced > 0n && traced < lead.amount ? traced : lead.amount;
        return next({
          label: again,
          caution:
            traced > 0n && traced < lead.amount
              ? `Continues from transaction ${shortId(lead.txid)} only (the first route here); other transfers into this address would be separate traces.`
              : undefined,
          route: seed(lead.txid, node.address, a.contract, share, lead.mixed_in ?? flows.find((f) => f.mixed_in)?.mixed_in ?? null),
        });
      }
      // Backward: the transfer this address made on the way (to `via`), traced further back.
      if (!lead.via) return null;
      const flows = t.flows.filter((f) => f.txid === lead.txid && f.from === node.address && f.to === lead.via && same(f));
      const traced = flows.reduce((s, f) => s + f.amount, 0n);
      return next({
        label: again,
        route: seed(lead.txid, lead.via, a.contract, traced > 0n ? traced : lead.amount, lead.mixed_in),
      });
    }
    if (k === "endpoint") {
      if (!forward) return null;
      const deposits = new Map<string, bigint>();
      for (const f of t.flows) if (f.to === node.address && same(f)) deposits.set(f.txid, (deposits.get(f.txid) ?? 0n) + f.amount);
      const [txid, share] = [...deposits].sort((x, y) => (y[1] > x[1] ? 1 : y[1] < x[1] ? -1 : 0))[0] ?? [];
      if (!txid || !share) return null;
      const others = deposits.size - 1;
      return next({
        label: "Trace onward through this service",
        caution:
          (lead.category === "sanctioned"
            ? "A sanctioned service: check legal and reporting obligations before acting on these funds. "
            : "") +
          "A service pools many customers' funds: after a deposit, which payments carry these funds is an allocation, not a link. Records from the service are more reliable." +
          (others > 0
            ? ` This follows the largest deposit (transaction ${shortId(txid)}); the ${others} other${others === 1 ? "" : "s"} would be separate traces.`
            : ""),
        route: seed(txid, node.address, a.contract, share, t.flows.find((f) => f.txid === txid && f.to === node.address && f.mixed_in)?.mixed_in ?? null, "forward"),
      });
    }
  }
  // An address on the way: the largest transfer into it (forward) or out of it (backward).
  const edges = t.graph.edges
    .filter((e) => e.source !== e.target && e.role.role !== "seed" && (forward ? e.target === node.id : e.source === node.id))
    .sort((x, y) => (y.equiv > x.equiv ? 1 : y.equiv < x.equiv ? -1 : 0));
  const edge = edges[0];
  if (!edge) return null;
  const others = new Set(edges.map((e) => e.txid)).size - 1;
  const caution =
    others > 0
      ? `Continues from the largest transfer ${forward ? "into" : "out of"} this address (transaction ${shortId(edge.txid)}) only; the ${others} other${others === 1 ? "" : "s"} would be separate traces.`
      : undefined;
  if (forward) {
    // What that transaction paid this address in this asset (a swap's payout too).
    const flows = t.flows.filter((f) => f.txid === edge.txid && f.to === node.address && same(f));
    const share = flows.reduce((s, f) => s + f.amount, 0n) || edge.amount;
    return next({ label: again, caution, route: seed(edge.txid, node.address, a.contract, share, edge.mixed_in) });
  }
  // Backward: the transfer this address made (to a swap contract too), traced further back.
  const to = edge.to;
  if (!to) return null;
  return next({ label: again, caution, route: seed(edge.txid, to, a.contract, edge.amount, edge.mixed_in) });
}

function GroupDetails({
  trace,
  display,
  id,
  onExpand,
  onClose,
}: {
  trace: Trace;
  display: Display;
  id: string;
  onExpand: (id: string) => void;
  onClose: () => void;
}) {
  const g = display.groups.get(id);
  if (!g) return null;
  const chain = g.kind === "chain";
  const members = g.members.map((m) => nodeById(trace, m)).filter((n): n is MNode => !!n);
  const single = g.amounts.length === 1 ? g.amounts[0]! : null;
  const lost = g.equivOut < g.equiv;
  return (
    <section className="details" aria-label="Selected group">
      <div className="details-head">
        <h3>{chain ? `${members.length} addresses in a row` : `${members.length} smaller branches`}</h3>
        <button type="button" className="btn subtle" onClick={onClose}>
          Close
        </button>
      </div>
      <p>
        {single ? <Amount units={single.amount} asset={single.asset} /> : shortAmounts(g.amounts)}{" "}
        <span className="muted small">{formatShare(g.equiv, trace.seedAmount)} of the traced amount</span>
      </p>
      <p className="small muted">
        {chain ? (
          <>
            The funds passed through these unlabelled addresses one after another; they are drawn as one step to keep the
            graph readable. {shortAmounts(g.amounts)} entered the first and {shortAmounts(g.amountsOut)} continued from the
            last.
            {lost &&
              g.amounts.length === 1 &&
              g.amountsOut.length === 1 &&
              assetKey(g.amounts[0]!.asset) === assetKey(g.amountsOut[0]!.asset) &&
              ` The other ${shortAmounts([{ asset: g.amounts[0]!.asset, amount: g.amounts[0]!.amount - g.amountsOut[0]!.amount }])} left in smaller branches (hidden at the current setting) or went to transaction fees.`}
          </>
        ) : (
          "These branches are drawn as one point to keep the graph readable. Each is still listed with the leads."
        )}
      </p>
      <ul className="evidence" style={{ maxHeight: 220, overflow: "auto" }}>
        {members.slice(0, 50).map((n) => (
          <li key={n.id}>
            <span className="mono">{n.label}</span>{" "}
            {shortAmounts([
              {
                asset: n.asset ?? trace.seedAsset,
                amount: n.lead ? n.leadAmount : n.amountIn > n.amountOut ? n.amountIn : n.amountOut,
              },
            ])}
            {n.lead ? ` (${n.lead.title})` : ""}
          </li>
        ))}
        {members.length > 50 && <li>and {members.length - 50} more</li>}
      </ul>
      <div className="actions">
        <button type="button" className="btn primary" onClick={() => onExpand(id)}>
          {chain ? "Show each address" : `Show all ${members.length}`}
        </button>
      </div>
    </section>
  );
}

/** Keeps the details in sight when something on the graph is clicked. */
export function DetailsPanel(props: Parameters<typeof DetailsBody>[0]) {
  const ref = useRef<HTMLDivElement>(null);
  const { selection } = props;
  useEffect(() => {
    if (!selection) return;
    ref.current?.scrollIntoView?.({ block: "start", behavior: "auto" });
  }, [selection]);
  return (
    <div ref={ref} className="details-anchor">
      <DetailsBody {...props} />
    </div>
  );
}

function DetailsBody({
  trace,
  display,
  onExpand,
  selection,
  selectedLead,
  onClose,
}: {
  trace: Trace;
  display: Display | null;
  onExpand: (id: string) => void;
  selection: Selection;
  selectedLead: number | null;
  onClose: () => void;
}) {
  const t = trace;

  if (selection?.type === "node" && isGroupId(selection.id) && display) {
    return <GroupDetails trace={t} display={display} id={selection.id} onExpand={onExpand} onClose={onClose} />;
  }

  if (selection?.type === "edge" && selection.id.startsWith("agg|") && display) {
    const el = display.elements.find((e) => e.data.id === selection.id);
    if (!el) return null;
    const label = (id: unknown) => {
      const s = String(id);
      const g = display.groups.get(s);
      if (g) return g.kind === "chain" ? `${g.members.length} addresses in a row` : `${g.members.length} smaller branches`;
      return nodeById(t, s)?.label ?? s;
    };
    const ids = new Set(display.edgeMembers.get(selection.id) ?? []);
    const members = t.graph.edges.filter((e) => ids.has(e.id)).sort((a, b) => (a.time ?? 0) - (b.time ?? 0));
    const loop = el.data.source === el.data.target;
    const equiv = loop ? members.reduce((m, e) => (e.equiv > m ? e.equiv : m), 0n) : members.reduce((s, e) => s + e.equiv, 0n);
    const amounts = loop
      ? members.filter((e) => e.equiv === equiv).slice(0, 1).map((e) => ({ asset: e.asset, amount: e.amount }))
      : groupByAsset(members.map((e) => ({ asset: e.asset, amount: e.amount })));
    return (
      <section className="details" aria-label="Selected flow">
        <div className="details-head">
          <h3>{loop ? "Funds moved to the same address" : "Funds moved (combined)"}</h3>
          <button type="button" className="btn subtle" onClick={onClose}>
            Close
          </button>
        </div>
        <p>
          {amounts.length === 1 ? <Amount units={amounts[0]!.amount} asset={amounts[0]!.asset} /> : shortAmounts(amounts)}{" "}
          <span className="muted small">{formatShare(equiv, t.seedAmount)} of the traced amount</span>
        </p>
        <p className="small">
          From <span className="mono">{label(el.data.source)}</span> to <span className="mono">{label(el.data.target)}</span>
        </p>
        <p className="small muted">
          {loop
            ? `The address paid itself ${members.length} time${members.length === 1 ? "" : "s"}. Each time the same coins moved again, so the amount is the largest single move, not a total.`
            : members.length === 1
              ? "One transfer."
              : `${members.length} transfers drawn as one line; the amount is their total.`}
        </p>
        <ul className="evidence" style={{ maxHeight: 220, overflow: "auto" }}>
          {members.slice(0, 30).map((e) => (
            <li key={e.id}>
              {shortAmounts([{ asset: e.asset, amount: e.amount }])}, {formatUtc(e.time)}{" "}
              <Id value={e.txid} short href={txHref(t, e.txid)} />
            </li>
          ))}
          {members.length > 30 && <li>and {members.length - 30} more</li>}
        </ul>
      </section>
    );
  }

  if (selection?.type === "edge") {
    const e = edgeById(t, selection.id);
    if (!e) return null;
    return t.source.kind === "bitcoin" ? (
      <EdgeDetails trace={t} edgeId={e.id} onClose={onClose} />
    ) : (
      <AccountEdgeDetails trace={t} edge={e} onClose={onClose} />
    );
  }

  return <NodeDetails trace={t} selection={selection} selectedLead={selectedLead} onClose={onClose} />;
}

/** Bitcoin: the whole payment is looked up (the traced share is part of an output). */
function EdgeDetails({ trace, edgeId, onClose }: { trace: Trace; edgeId: string; onClose: () => void }) {
  const t = trace;
  const e = edgeById(t, edgeId)!;
  const from = nodeById(t, e.source);
  const to = nodeById(t, e.target);
  // The whole on-chain payment this traced share is part of.
  const whole = useOnChainAmount(e.txid, to?.address ?? null, "to");
  // Traced funds can reach the payment from several input addresses (one line each).
  const siblings = t.graph.edges.filter((x) => x.txid === e.txid && x.target === e.target && x.source !== x.target);
  const tracedInPayment = siblings.reduce((s, x) => s + x.amount, 0n);
  const mixed = t.flows.some((f) => f.txid === e.txid && f.to === to?.address && f.mixed_in);
  return (
    <section className="details" aria-label="Selected flow">
      <div className="details-head">
        <h3>Funds moved</h3>
        <button type="button" className="btn subtle" onClick={onClose}>
          Close
        </button>
      </div>
      <p>
        <Amount units={e.amount} asset={e.asset} />{" "}
        <span className="muted small">{formatShare(e.equiv, t.seedAmount)} of the traced amount</span>
      </p>
      {whole.amount !== null && whole.amount > 0 && (
        <p className="small">
          The transaction paid <Amount units={whole.amount} asset={e.asset} /> to this address.{" "}
          {siblings.length > 1 && (
            <>
              Traced funds reached it from {siblings.length} input addresses, <Amount units={tracedInPayment} asset={e.asset} />{" "}
              in all; this line is the part from {from?.label ?? e.source}.{" "}
            </>
          )}
          {tracedInPayment >= BigInt(whole.amount) ? (
            "All of it is traced funds."
          ) : (
            <>
              The other <Amount units={BigInt(whole.amount) - tracedInPayment} asset={e.asset} />{" "}
              {mixed ? "came from other funds mixed in this transaction." : "is not part of the funds traced here."}
            </>
          )}
        </p>
      )}
      <p className="small">
        From <span className="mono">{from?.label ?? e.source}</span> to <span className="mono">{to?.label ?? e.target}</span>
      </p>
      {e.role.role !== "swap" && e.role.role !== "seed" && <p className="small">{roleText(e.role)}</p>}
      {e.note && <p className="small muted">{e.note}</p>}
      <p className="small">
        {formatUtc(e.time)}
        {e.peel &&
          ". Part of a peel chain: a large amount repeatedly splits off a smaller payment and moves the rest on to a new address."}
      </p>
      <p className="small">
        Transaction <Id value={e.txid} short href={txHref(t, e.txid)} />
      </p>
      <ItemNote chain={t.chain} target="transaction" item={e.txid} />
    </section>
  );
}

/** Account chains: the transfer as on chain, and the traced part of it. */
function AccountEdgeDetails({ trace, edge: e, onClose }: { trace: Trace; edge: MEdge; onClose: () => void }) {
  const t = trace;
  const from = nodeById(t, e.source);
  const to = nodeById(t, e.target);
  const flows = t.flows.filter(
    (f) => f.txid === e.txid && (e.from === undefined || f.from === e.from) && (e.to === undefined || f.to === e.to) && assetKey(f.asset) === assetKey(e.asset),
  );
  const onChain = flows.reduce((s, f) => s + (f.transfer ?? 0n), 0n);
  const role = e.role.role;
  const title =
    role === "seed"
      ? "The payment traced back"
      : role === "swap"
        ? to?.kind === "swap"
          ? "Given in a swap"
          : "Received from a swap"
        : role === "source"
          ? "Funds came from here"
          : "Funds moved";
  return (
    <section className="details" aria-label="Selected flow">
      <div className="details-head">
        <h3>{title}</h3>
        <button type="button" className="btn subtle" onClick={onClose}>
          Close
        </button>
      </div>
      <p>
        <Amount units={e.amount} asset={e.asset} />{" "}
        <span className="muted small">{formatShare(e.equiv, t.seedAmount)} of the traced amount</span>
      </p>
      {assetKey(e.asset) !== assetKey(t.seedAsset) && (
        <p className="small muted">
          Stands for <Amount units={e.equiv} asset={t.seedAsset} /> of the traced {t.seedAsset.symbol}.
        </p>
      )}
      {onChain > 0n && role !== "seed" && (
        <p className="small">
          The transfer {flows.length > 1 ? `(${flows.length} transfers)` : ""} was <Amount units={onChain} asset={e.asset} /> on
          chain.{" "}
          {e.amount >= onChain
            ? "All of it is traced funds."
            : e.mixed_in
              ? `The traced part is an allocation under the ${RULE_NAMES[t.rule]} rule: the sender also held other funds.`
              : "The rest is not part of the funds traced here."}
        </p>
      )}
      <p className="small">
        From <span className="mono">{e.from ? shortId(e.from) : (from?.label ?? e.source)}</span> to{" "}
        <span className="mono">{e.to ? shortId(e.to) : (to?.label ?? e.target)}</span>
        {role === "swap" && to?.kind === "swap" && " (the swap contract)"}
        {role === "swap" && from?.kind === "swap" && " (paid out by the swap contract)"}
      </p>
      {role === "payment" && <p className="small">Payment (funds moved to another address)</p>}
      {role === "source" && <p className="small">Source (funds came from this address)</p>}
      {role === "seed" && (
        <p className="small">The payment this trace starts from: everything to its left is where these funds came from.</p>
      )}
      {e.note && role !== "seed" && <p className="small muted">{e.note}</p>}
      {e.mixed_in && isCertain(e) && (
        <p className="small muted">
          Other funds reached the sender in or after transaction{" "}
          <Id value={e.mixed_in} short href={txHref(t, e.mixed_in)} copy={false} />, but too little to replace any of the
          traced funds: this amount is an on-chain fact under every rule.
        </p>
      )}
      {e.mixed_in && !isCertain(e) && (
        <p className="small muted">
          Amounts here are allocations ({allocationTag(t)}): the traced funds were mixed with other funds or swapped in
          transaction <Id value={e.mixed_in} short href={txHref(t, e.mixed_in)} copy={false} />.
          {certainPart(e) !== null && (
            <>
              {" "}
              Whatever the rule, at least <Amount units={certainPart(e)!} asset={e.asset} /> of it is traced funds.
            </>
          )}
        </p>
      )}
      <p className="small">{formatUtc(e.time, "time not recorded")}</p>
      <p className="small">
        Transaction <Id value={e.txid} short href={txHref(t, e.txid)} />
      </p>
      <ItemNote chain={t.chain} target="transaction" item={e.txid} />
    </section>
  );
}

/** A swap: what was given and what came back, and through which contracts. */
function SwapDetails({ trace, node, onClose }: { trace: Trace; node: MNode; onClose: () => void }) {
  const s = node.swap!;
  const address = trace.graph.edges.find((e) => e.target === node.id)?.from ?? null;
  return (
    <section className="details" aria-label="Selected swap">
      <div className="details-head">
        <h3>Swap via {s.via}</h3>
        <button type="button" className="btn subtle" onClick={onClose}>
          Close
        </button>
      </div>
      <p>
        Swapped {shortAmounts(s.gave)} for {shortAmounts(s.got)}
      </p>
      <dl className="request-list">
        <dt>Gave</dt>
        <dd>
          {groupByAsset(s.gave).map((x) => (
            <div key={assetKey(x.asset)}>
              <Amount units={x.amount} asset={x.asset} />
            </div>
          ))}
        </dd>
        <dt>Received</dt>
        <dd>
          {groupByAsset(s.got).map((x) => (
            <div key={assetKey(x.asset)}>
              <Amount units={x.amount} asset={x.asset} />
            </div>
          ))}
        </dd>
        {address && (
          <>
            <dt>By</dt>
            <dd>
              <Id value={address} short href={addressHref(trace, address)} />
            </dd>
          </>
        )}
        <dt>Contracts</dt>
        <dd>
          {s.contracts.map((c) => (
            <div key={c}>
              <Id value={c} short href={addressHref(trace, c)} />
            </div>
          ))}
        </dd>
        <dt>Transaction</dt>
        <dd>
          <Id value={s.txid} short href={txHref(trace, s.txid)} />
        </dd>
      </dl>
      <p className="small muted">
        These are the traced parts: the traced share of what was given, applied to what came back. Amounts after a swap are
        allocations (medium confidence), not on-chain facts; the trace continues {trace.direction === "forward" ? "in the asset received" : "back through the asset given"}.
        The DEX is named from a label or the contract's verified name.
      </p>
    </section>
  );
}

const DAY = 86_400;
/** Gaps at least this long on a route are pointed out (funds sat still). */
const LONG_GAP_DAYS = 30;

function days(seconds: number): string {
  const d = Math.round(seconds / DAY);
  return d < 1 ? "less than a day" : d === 1 ? "1 day" : d < 60 ? `${d} days` : `${Math.round(d / 30.4)} months`;
}

/** When traced funds reached this address and when they left it. */
function NodeTimes({ trace, node }: { trace: Trace; node: MNode }) {
  if (!node.address) return null;
  const a = node.address;
  const mine = (f: { asset: { contract: string | null } }) => !node.asset || trace.chain === "bitcoin" || assetKey(f.asset) === assetKey(node.asset);
  const ins = trace.flows.filter((f) => f.to === a && f.from !== a && f.time !== null && mine(f)).map((f) => f.time!);
  const outs = trace.flows.filter((f) => f.from === a && f.to !== a && f.time !== null && mine(f)).map((f) => f.time!);
  if (ins.length === 0 && outs.length === 0) return null;
  const first = ins.length ? Math.min(...ins) : null;
  const last = outs.length ? Math.max(...outs) : null;
  const left = outs.length ? Math.min(...outs) : null;
  return (
    <p className="small">
      {first !== null && <>Traced funds first arrived {formatUtc(first)}. </>}
      {left !== null && (
        <>
          They left {formatUtc(left)}
          {last !== null && last !== left ? ` (last ${formatUtc(last)})` : ""}
          {first !== null && left >= first ? `, ${days(left - first)} later` : ""}.
        </>
      )}
    </p>
  );
}

/** The route to a lead as dated steps, with long pauses pointed out. */
function RouteTimeline({ trace, lead }: { trace: Trace; lead: MLead }) {
  // A step's time; "unconfirmed" only for a transaction the trace fetched without a block,
  // "not fetched" for one beyond the limits (only its id is known).
  const timeOf = (txid: string): { time: number | null; fetched: boolean } => {
    const fs = trace.flows.filter((f) => f.txid === txid);
    const t = fs.filter((f) => f.time !== null).map((f) => f.time!);
    if (t.length) return { time: Math.min(...t), fetched: true };
    const seed = seedOutputTime(trace, txid);
    if (seed) return { time: seed.time, fetched: true };
    return { time: null, fetched: fs.length > 0 };
  };
  const steps = lead.path.map((txid) => ({ txid, ...timeOf(txid) }));
  return (
    <details className="route-timeline" open={steps.length <= 6}>
      <summary className="small">
        Route in time ({steps.length} transactions{steps[0]?.time && steps.at(-1)?.time ? `, ${days(Math.abs(steps.at(-1)!.time! - steps[0]!.time!))}` : ""})
      </summary>
      <ol className="evidence">
        {steps.map((st, i) => {
          const prev = i > 0 ? steps[i - 1]!.time : null;
          const gap = st.time !== null && prev !== null ? Math.abs(st.time - prev) : null;
          return (
            <li key={`${st.txid}-${i}`}>
              {st.time !== null
                ? formatUtc(st.time)
                : st.fetched
                  ? trace.chain === "bitcoin"
                    ? "unconfirmed"
                    : "time not recorded"
                  : "not fetched (beyond the trace's limits)"}{" "}
              <Id value={st.txid} short href={txHref(trace, st.txid)} />
              {gap !== null && gap >= LONG_GAP_DAYS * DAY && <strong className="small"> · funds sat {days(gap)} before this</strong>}
            </li>
          );
        })}
      </ol>
    </details>
  );
}

function NodeDetails({
  trace,
  selection,
  selectedLead,
  onClose,
}: {
  trace: Trace;
  selection: Selection;
  selectedLead: number | null;
  onClose: () => void;
}) {
  const t = trace;
  const node =
    selection?.type === "node" ? nodeById(t, selection.id) : selectedLead !== null ? nodeForLead(t, selectedLead) : undefined;
  if (!node) return null;
  if (node.swap) return <SwapDetails trace={t} node={node} onClose={onClose} />;
  // Several leads can end at one address: show the chosen one, and list the others.
  const here = node.lead ? [node.lead.index, ...node.lead.others] : [];
  const leadIndex = selectedLead !== null && here.includes(selectedLead) ? selectedLead : here[0];
  const lead = leadIndex !== undefined ? t.leads[leadIndex] : undefined;
  const otherLeads = here.filter((i) => i !== leadIndex);
  const account = t.chain !== "bitcoin";
  // The highlighted route is one route; say so when it carries only part of the amount.
  const routeEquiv =
    lead && leadIndex !== undefined
      ? (() => {
          const p = leadPath(t, leadIndex);
          const forward = t.direction === "forward";
          return t.graph.edges
            .filter((e) => p.edges.has(e.id) && e.source !== e.target && (forward ? e.target : e.source) === node.id)
            .reduce((s, e) => s + e.equiv, 0n);
        })()
      : 0n;
  const routeAmount =
    lead && leadIndex !== undefined
      ? (() => {
          const p = leadPath(t, leadIndex);
          const forward = t.direction === "forward";
          return t.graph.edges
            .filter((e) => p.edges.has(e.id) && e.source !== e.target && (forward ? e.target : e.source) === node.id)
            .reduce((s, e) => s + e.amount, 0n);
        })()
      : 0n;
  const partRoute = lead !== undefined && lead.hops > 0 && routeEquiv > 0n && routeEquiv * 100n < lead.equiv * 99n;
  const seen = t.labelsSeen.find((l) => l.address === node.address);
  const next = nextTrace(t, node, lead);
  // Same address drawn in another asset (account chains, after a swap).
  const twins = account && node.address ? t.graph.nodes.filter((n) => n.address === node.address && n.id !== node.id) : [];
  // The chosen lead's own title: several leads can end at one address (one per sweep, say),
  // and the node's name is only one of them.
  const title =
    lead?.title ?? node.entity ?? (node.seed ? "Start of the trace" : node.kind === "transaction" ? "Transaction" : "Address");
  const btcView = t.source.kind === "bitcoin" ? t.source.view : null;
  const btcNode = btcView?.graph.nodes.find((n) => n.id === node.id);
  const nodeAsset = node.asset ?? t.seedAsset;

  return (
    <section className="details" aria-label="Selected item">
      <div className="details-head">
        <h3>{title}</h3>
        <button type="button" className="btn subtle" onClick={onClose}>
          Close
        </button>
      </div>
      {node.address && <Id value={node.address} />}
      {node.txid && <Id value={node.txid} short href={txHref(t, node.txid)} />}
      {/* One confidence on the card: the lead's (with its basis) when this is a lead, else
          how sure the identification of this address is. */}
      {lead ? (
        <div className="lead-meta">
          {(lead.category ?? node.category) && <CategoryTag category={(lead.category ?? node.category)!} />}
          <Meter confidence={lead.confidence} />
          <Basis claim={lead.claim} />
          {isAllocated(t, lead) && <span className="small muted">{allocationTag(t)}</span>}
        </div>
      ) : (
        (node.category || node.confidence) && (
          <div className="lead-meta">
            {node.category && <CategoryTag category={node.category} />}
            {node.confidence && (
              <>
                <Meter confidence={node.confidence} />
                <span className="small muted">identification</span>
              </>
            )}
          </div>
        )
      )}
      {/* Actions first: the card scrolls, and these are what an investigator does next. */}
      <div className="actions">
        {next && (
          <a className="btn" href={href(next.route)} title={next.caution}>
            {next.label}
          </a>
        )}
        {node.address && (
          <a className="btn" href={addressHref(t, node.address)}>
            Open address
          </a>
        )}
        {node.address && (
          <a className="btn subtle" href={href({ page: "labels", address: node.address })}>
            Labels
          </a>
        )}
      </div>
      {next?.caution && <p className="small muted">{next.caution}</p>}
      {(node.address || node.txid) && (
        <ItemNote
          chain={t.chain}
          target={node.address ? "address" : "transaction"}
          item={(node.address ?? node.txid)!}
        />
      )}
      {/* What the investigator sends out comes next, before the explanations. */}
      {lead &&
        lead.kind.kind === "endpoint" &&
        lead.category !== "mixer" &&
        (btcView && btcNode && leadIndex !== undefined ? (
          <RequestBlock view={btcView} node={btcNode} lead={btcView.report.leads[leadIndex]!} />
        ) : account ? (
          <AccountRequestBlock trace={t} node={node} lead={lead} />
        ) : null)}
      {here.some((i) => t.leads[i]?.kind.kind === "at_rest") &&
        (btcView && btcNode ? (
          <FreezeBlock view={btcView} node={btcNode} leads={here.map((i) => btcView.report.leads[i]!).filter(Boolean)} />
        ) : account ? (
          <AccountFreezeBlock trace={t} node={node} leads={here.map((i) => t.leads[i]!).filter((l) => l.kind.kind === "at_rest")} />
        ) : null)}
      {lead && (
        <div style={{ display: "grid", gap: 6 }}>
          <p>
            <strong>{leadKindName(lead.kind, t.chain)}:</strong> <Amount units={lead.amount} asset={lead.asset} />{" "}
            <span className="muted small">{formatShare(lead.equiv, t.seedAmount)}</span>
          </p>
          {assetKey(lead.asset) !== assetKey(t.seedAsset) && (
            <p className="small muted">
              Reached after a swap: stands for <Amount units={lead.equiv} asset={t.seedAsset} /> of the traced amount.
            </p>
          )}
          <p className="small muted">{leadKindExplanation(lead.kind, lead.category, t.direction, t.chain, lead.title)}</p>
          {lead.category && <p className="small">Category: {categoryName(lead.category)}</p>}
          <ClaimExplained claim={lead.claim} />
          {account && certainPart(lead) !== null && (
            <p className="small">
              Whatever the rule, at least <Amount units={certainPart(lead)!} asset={lead.asset} /> of it is traced funds: the
              other funds the addresses on the way held could not have covered more of it.
            </p>
          )}
          {account && lead.mixed_in && isCertain(lead) && (
            <p className="small muted">
              Other funds reached an address on the way in or after transaction {shortId(lead.mixed_in)}, but too little to
              replace any of these funds (for example dust from a look-alike address): the amount is an on-chain fact under
              every rule.
            </p>
          )}
          {account && isAllocated(t, lead) && lead.claim.kind !== "inference" && (
            <p className="small muted">
              The amount is {t.rule === "poison" ? "an upper bound under the Poison rule" : `an allocation under the ${RULE_NAMES[t.rule]} rule`}
              {lead.mixed_in ? `: the traced funds were mixed with other funds (or swapped) in or after transaction ${shortId(lead.mixed_in)}` : ""}
              . The identification above has its own confidence.
            </p>
          )}
          <p className="small muted">
            {lead.hops === 0 ? "At the start of the trace" : `Reached after ${lead.hops} hop${lead.hops === 1 ? "" : "s"}`}
            {lead.first_time !== null ? `, first on ${formatUtc(lead.first_time)}` : ""}.
          </p>
          {partRoute && (
            <p className="small muted">
              The highlighted route carries {shortAmounts([{ asset: lead.asset, amount: routeAmount }])} of these{" "}
              {shortAmounts([{ asset: lead.asset, amount: lead.amount }])}; the rest moved by other routes (smaller ones may be
              hidden on the graph).
            </p>
          )}
          {otherLeads.length > 0 && (
            <div className="small">
              Funds also reached this address by {otherLeads.length === 1 ? "another route" : `${otherLeads.length} other routes`} (in
              all, <Amount units={here.reduce((sum, i) => sum + (t.leads[i]?.amount ?? 0n), 0n)} asset={lead.asset} /> in{" "}
              {here.length} leads here):
              <ul className="evidence">
                {[
                  ...otherLeads
                    .reduce((m, i) => {
                      const l = t.leads[i]!;
                      const g = m.get(l.title) ?? { title: l.title, amount: 0n, n: 0, asset: l.asset };
                      g.amount += l.amount;
                      g.n += 1;
                      return m.set(l.title, g);
                    }, new Map<string, { title: string; amount: bigint; n: number; asset: MLead["asset"] }>())
                    .values(),
                ].map((g) => (
                  <li key={g.title}>
                    {g.title}: <Amount units={g.amount} asset={g.asset} />
                    {g.n > 1 && <span className="muted"> ({g.n} {account ? "leads" : "coins"})</span>}
                  </li>
                ))}
              </ul>
            </div>
          )}
        </div>
      )}
      {!lead && seen && <ClaimExplained claim={seen.claim} />}
      {twins.length > 0 && (
        <p className="small muted">
          This address is also drawn for its traced {twins.map((n) => n.asset?.symbol ?? "").filter(Boolean).join(" and ")}: the
          engine follows each asset of an address separately (a swap turns one into the other).
        </p>
      )}
      <NodeTimes trace={t} node={node} />
      {lead && lead.path.length > 1 && <RouteTimeline trace={t} lead={lead} />}
      <dl className="facts" hidden={node.equivIn === 0n && node.equivOut === 0n}>
        <div className="fact">
          <dt>Traced funds in</dt>
          <dd>
            <Amount units={node.amountIn} asset={nodeAsset} />
          </dd>
        </div>
        <div className="fact">
          <dt>Traced funds out</dt>
          <dd>
            <Amount units={node.amountOut} asset={nodeAsset} />
          </dd>
        </div>
      </dl>
    </section>
  );
}
