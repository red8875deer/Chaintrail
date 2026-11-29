// An Ethereum or Tron transaction: who sent it, whether it succeeded, its fee and method, and
// every value movement in it (native, internal and token transfers), each traceable.

import { call } from "../api/client";
import type { AccountChain, AccountTxView as View, TransferView } from "../api/types";
import { AccountWho, AssetTag, transferKindHelp, transferKindName } from "../components/account";
import { Amount, ErrorBox, Id, Loading, useLoad } from "../components/bits";
import { CHAIN_NAMES, sameAsset } from "../lib/assets";
import { formatAmount, formatInt, formatUtc, shortId } from "../lib/format";
import { href } from "../lib/route";

/** Net change per asset for one address in the transaction (from its transfers). */
export function netChanges(tx: View, address: string): { asset: TransferView["asset"]; net: bigint }[] {
  const out: { asset: TransferView["asset"]; net: bigint }[] = [];
  for (const t of tx.transfers) {
    if (t.from === t.to) continue;
    const sign = t.to === address ? 1n : t.from === address ? -1n : 0n;
    if (sign === 0n) continue;
    let row = out.find((r) => sameAsset(r.asset, t.asset));
    if (!row) {
      row = { asset: t.asset, net: 0n };
      out.push(row);
    }
    row.net += sign * BigInt(t.amount);
  }
  return out.filter((r) => r.net !== 0n);
}

/** Transfers in the same transaction that a trace seeded at `t` follows together with it. */
function seedSiblings(tx: View, t: TransferView): number {
  return tx.transfers.filter((x) => x !== t && x.to === t.to && x.from !== x.to && sameAsset(x.asset, t.asset)).length;
}

function TraceButtons({ chain, tx, t }: { chain: AccountChain; tx: View; t: TransferView }) {
  if (t.from === t.to) return <span className="muted small">Paid to itself</span>;
  const params = (direction: "forward" | "backward") => ({
    chain,
    hash: tx.hash,
    to: t.to,
    token: t.asset.contract ?? undefined,
    direction,
    run: true,
  });
  const more = seedSiblings(tx, t);
  const together = more > 0 ? ` (with the other ${more} ${t.asset.symbol} transfer${more === 1 ? "" : "s"} to this address in this transaction)` : "";
  return (
    <>
      <a
        className="btn subtle"
        href={href({ page: "atrace", chain, params: params("forward") })}
        title={`Follow the ${t.asset.symbol} this transaction paid to ${t.to}${together}`}
      >
        Where it went
      </a>
      <a
        className="btn subtle"
        href={href({ page: "atrace", chain, params: params("backward") })}
        title={`Trace back where the ${t.asset.symbol} paid to ${t.to} came from${together}`}
      >
        Where it came from
      </a>
    </>
  );
}

export function AccountTxView({ chain, hash }: { chain: AccountChain; hash: string }) {
  const { data: tx, error, loading } = useLoad(() => call("account_tx", { chain, hash }), [chain, hash]);
  const sender = tx ? netChanges(tx, tx.from) : [];
  const gave = sender.filter((r) => r.net < 0n);
  const got = sender.filter((r) => r.net > 0n);
  return (
    <div className="page">
      <div className="page-inner">
        <header style={{ display: "grid", gap: 6 }}>
          <p className="muted small">{CHAIN_NAMES[chain]} transaction</p>
          <h1 className="mono" style={{ fontSize: "1.1rem", overflowWrap: "anywhere" }}>
            {hash}
          </h1>
        </header>
        {loading && <Loading what="Loading transaction…" />}
        <ErrorBox error={error} />
        {tx && (
          <>
            <div className="actions">
              <Id value={tx.hash} short />
            </div>
            <section className="panel">
              <dl className="facts">
                <div className="fact">
                  <dt>Confirmed</dt>
                  <dd>{tx.block ? `${formatUtc(tx.block.time)}, block ${formatInt(tx.block.height)}` : "Not yet"}</dd>
                </div>
                <div className="fact">
                  <dt>Result</dt>
                  <dd>
                    {tx.success ? (
                      <span className="status-ok">Succeeded</span>
                    ) : (
                      <span className="status-failed">Failed</span>
                    )}
                  </dd>
                </div>
                <div className="fact">
                  <dt>Fee</dt>
                  <dd>
                    <Amount units={tx.fee} asset={tx.fee_asset} />
                    <span className="muted small"> paid by the sender</span>
                  </dd>
                </div>
                <div className="fact">
                  <dt>Method</dt>
                  <dd className="mono small">{tx.method ?? (tx.to ? "none (a plain payment)" : "contract creation")}</dd>
                </div>
              </dl>
              {!tx.success && (
                <p className="callout small" role="note">
                  This transaction failed: it paid its fee but moved no value. There is nothing to trace in it.
                </p>
              )}
            </section>
            <div className="io">
              <section className="panel">
                <div className="panel-head">
                  <h2>Sent by</h2>
                </div>
                <AccountWho chain={chain} address={tx.from} label={tx.from_label} />
              </section>
              <section className="panel">
                <div className="panel-head">
                  <h2>{tx.method ? "Called" : "To"}</h2>
                </div>
                <AccountWho chain={chain} address={tx.to} label={tx.to_label} />
                {tx.method && (
                  <p className="small muted" style={{ marginTop: 6 }}>
                    The transaction called <span className="mono">{tx.method}</span> on this address. Where value went is
                    in the transfers below.
                  </p>
                )}
              </section>
            </div>
            {gave.length > 0 && got.length > 0 && (
              <p className="callout small" role="note">
                In this transaction the sender gave {gave.map((r) => formatAmount(-r.net, r.asset)).join(" and ")} and
                received {got.map((r) => formatAmount(r.net, r.asset)).join(" and ")}: an exchange of one asset for
                another (a swap, when made through a DEX contract). A trace follows the value into the asset received.
              </p>
            )}
            <section className="panel">
              <div className="panel-head">
                <h2>Transfers</h2>
                <span className="muted small">
                  {tx.transfers.length === 0
                    ? tx.success
                      ? "This transaction moved no value."
                      : "None: the transaction failed."
                    : `${tx.transfers.length} in this transaction, in order`}
                </span>
              </div>
              {tx.transfers.length > 0 && (
                <div className="table-scroll">
                  <table className="ledger transfers stack">
                    <thead>
                      <tr>
                        <th>#</th>
                        <th>What</th>
                        <th>From → to</th>
                        <th className="num">Amount</th>
                        <th>
                          <span className="sr-only">Trace</span>
                        </th>
                      </tr>
                    </thead>
                    <tbody>
                      {tx.transfers.map((t) => (
                        <tr key={t.index}>
                          <td className="small muted" data-label="#">
                            {t.index}
                          </td>
                          <td>
                            <span className="small" title={transferKindHelp(chain, t.kind)}>
                              {transferKindName(chain, t.kind)}
                            </span>
                            <br />
                            <AssetTag chain={chain} asset={t.asset} />
                          </td>
                          <td>
                            <div className="from-to">
                              <AccountWho chain={chain} address={t.from} label={t.from_label} short />
                              <span aria-label="to" className="muted">
                                →
                              </span>
                              <AccountWho chain={chain} address={t.to} label={t.to_label} short />
                            </div>
                          </td>
                          <td className="num" data-label="Amount">
                            <Amount units={t.amount} asset={t.asset} />
                          </td>
                          <td>
                            <div className="row-actions">
                              <TraceButtons chain={chain} tx={tx} t={t} />
                            </div>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
              {tx.transfers.length > 0 && (
                <p className="small muted" style={{ marginTop: 8 }}>
                  A trace starts from what this transaction paid one address in one asset: “Where it went” follows it
                  onward, “Where it came from” traces the sender's funds back. Transfers are on-chain facts; names come
                  from third-party labels.
                </p>
              )}
            </section>
            <p className="small muted">
              <Id value={tx.hash} copy /> {tx.block && <span>· block hash {shortId(tx.block.hash)}</span>}
            </p>
          </>
        )}
      </div>
    </div>
  );
}
