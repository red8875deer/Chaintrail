// An Ethereum or Tron address: what it is (contract or not, verified name), its labels, its
// activity counts and native balance, and its movements newest first (paged), each traceable.

import { useEffect, useState } from "react";
import { call } from "../api/client";
import type { AccountChain, AddressTransferView, TokenBalanceView } from "../api/types";
import { AccountWho, AssetTag, transferKindHelp, transferKindName } from "../components/account";
import { Amount, ErrorBox, Id, Loading, useLoad } from "../components/bits";
import { CHAIN_NAMES, tokenStatus } from "../lib/assets";
import { formatInt, formatUtc, shortId } from "../lib/format";
import { href } from "../lib/route";
import { LabelList } from "./AddressView";

/** Current token balances: official tokens first; look-alikes flagged; the rest folded (anyone
 * can create a token and send it to any address, so most are spam). */
function TokenBalances({ chain, tokens, error }: { chain: AccountChain; tokens?: TokenBalanceView[] | null; error?: string | null }) {
  if (error) return <p className="small muted">Token balances could not be listed ({error}).</p>;
  if (!tokens) return null;
  if (tokens.length === 0) return <p className="small muted">No token balances.</p>;
  const rank = (t: TokenBalanceView) => ({ official: 0, lookalike: 1, other: 2, native: 3 })[tokenStatus(chain, t.asset)];
  const known = tokens.filter((t) => rank(t) < 2).sort((a, b) => rank(a) - rank(b));
  const other = tokens.filter((t) => rank(t) >= 2);
  const row = (t: TokenBalanceView, i: number) => (
    <tr key={`${t.asset.contract}-${i}`}>
      <td>
        <AssetTag chain={chain} asset={t.asset} />
      </td>
      <td className="num">
        <Amount units={t.amount} asset={t.asset} />
      </td>
    </tr>
  );
  return (
    <div style={{ marginTop: 10 }}>
      <h3 className="small">Token balances now</h3>
      {known.length > 0 && (
        <table className="ledger">
          <tbody>{known.map(row)}</tbody>
        </table>
      )}
      {other.length > 0 && (
        <details>
          <summary className="small">
            {other.length} other token{other.length === 1 ? "" : "s"} (anyone can create a token and send it to any address: most are
            worthless)
          </summary>
          <table className="ledger">
            <tbody>{other.map(row)}</tbody>
          </table>
        </details>
      )}
    </div>
  );
}

function TraceLinks({ chain, address, t }: { chain: AccountChain; address: string; t: AddressTransferView }) {
  if (t.direction === "self") return <span className="muted small">Paid itself</span>;
  // A trace starts from what the transaction paid one address in one asset: this address for
  // a payment in, the counterparty for a payment out.
  const to = t.direction === "in" ? address : t.counterparty;
  const params = (direction: "forward" | "backward") => ({
    chain,
    hash: t.tx_hash,
    to,
    token: t.asset.contract ?? undefined,
    direction,
    run: true,
  });
  const incoming = t.direction === "in";
  return (
    <>
      <a
        className="btn subtle"
        href={href({ page: "atrace", chain, params: params("forward") })}
        title={incoming ? `Follow the ${t.asset.symbol} this address received here` : `Follow this payment onward from ${t.counterparty}`}
      >
        Where it went
      </a>
      <a
        className="btn subtle"
        href={href({ page: "atrace", chain, params: params("backward") })}
        title={incoming ? `Trace back where this payment to the address came from` : `Trace back where the funds this address paid came from`}
      >
        Where it came from
      </a>
    </>
  );
}

export function AccountAddressView({ chain, address }: { chain: AccountChain; address: string }) {
  const { data, error, loading } = useLoad(() => call("account_address", { chain, address }), [chain, address]);
  /** Older pages loaded with "Show older". */
  const [older, setOlder] = useState<AddressTransferView[]>([]);
  const [next, setNext] = useState<string | null>(null);
  const [moreError, setMoreError] = useState<unknown>(null);
  const [loadingMore, setLoadingMore] = useState(false);
  useEffect(() => {
    setOlder([]);
    setMoreError(null);
    setNext(data?.next ?? null);
  }, [data]);
  const more = async () => {
    if (!next) return;
    setLoadingMore(true);
    setMoreError(null);
    try {
      const v = await call("account_address", { chain, address, cursor: next });
      setOlder((o) => [...o, ...v.transfers]);
      setNext(v.next);
    } catch (e) {
      setMoreError(e);
    } finally {
      setLoadingMore(false);
    }
  };
  const rows = data ? [...data.transfers, ...older] : [];
  const shown = data?.address ?? address;
  return (
    <div className="page">
      <div className="page-inner">
        <header style={{ display: "grid", gap: 6 }}>
          <p className="muted small">{CHAIN_NAMES[chain]} address</p>
          <h1 className="mono" style={{ fontSize: "1.3rem", overflowWrap: "anywhere" }}>
            {shown}
          </h1>
        </header>
        {loading && <Loading what="Loading address…" />}
        <ErrorBox error={error} />
        {data && (
          <>
            <section className="panel">
              <div className="panel-head">
                <h2>Who owns it</h2>
                <a className="btn subtle" href={href({ page: "labels", address: shown })}>
                  Add a label
                </a>
              </div>
              <LabelList labels={data.labels} />
            </section>
            <section className="panel">
              <dl className="facts">
                <div className="fact">
                  <dt>Kind</dt>
                  <dd>{data.summary.is_contract ? "Contract" : "Account (not a contract)"}</dd>
                </div>
                {data.summary.contract_name && (
                  <div className="fact">
                    <dt>Verified contract name</dt>
                    <dd className="mono">{data.summary.contract_name}</dd>
                  </div>
                )}
                <div className="fact">
                  <dt>{data.native.symbol} balance</dt>
                  <dd>
                    <Amount units={data.summary.balance} asset={data.native} />
                  </dd>
                </div>
                <div className="fact">
                  <dt>Transactions</dt>
                  <dd>{formatInt(data.summary.tx_count)}</dd>
                </div>
                <div className="fact">
                  <dt>Token transfers</dt>
                  <dd>{formatInt(data.summary.token_transfer_count)}</dd>
                </div>
                <div className="fact">
                  <dt>Active</dt>
                  <dd className="small">
                    {data.summary.first_seen || data.summary.last_seen
                      ? `${formatUtc(data.summary.first_seen, "?")} to ${formatUtc(data.summary.last_seen, "?")}`
                      : "not known"}
                  </dd>
                </div>
              </dl>
              {data.summary.is_contract && (
                <p className="small muted" style={{ marginTop: 10 }}>
                  A contract holds code; funds sent to it are pooled by that code, so a trace stops here (or, for a swap,
                  continues in the asset received).
                  {data.summary.contract_name &&
                    " The verified name is what its source code calls it: a fact about the code, not about who runs it."}
                </p>
              )}
              <TokenBalances chain={chain} tokens={data.tokens} error={data.tokens_error} />
            </section>
            <section className="panel">
              <div className="panel-head">
                <h2>Activity</h2>
                <span className="muted small">
                  {rows.length === 0 ? "No movements found." : `${rows.length} most recent movement${rows.length === 1 ? "" : "s"}, newest first`}
                </span>
              </div>
              {rows.length > 0 && (
                <table className="ledger activity stack">
                  <thead>
                    <tr>
                      <th>Date</th>
                      <th>Transaction</th>
                      <th>With</th>
                      <th>What</th>
                      <th className="num">Change for this address</th>
                      <th>
                        <span className="sr-only">Trace</span>
                      </th>
                    </tr>
                  </thead>
                  <tbody>
                    {rows.map((t, i) => (
                      <tr key={`${t.tx_hash}-${i}`}>
                        <td className="small">{formatUtc(t.time)}</td>
                        <td>
                          <a className="mono small" href={href({ page: "atx", chain, hash: t.tx_hash })} title={t.tx_hash}>
                            {shortId(t.tx_hash, 10, 8)}
                          </a>
                        </td>
                        <td>
                          <span className="small muted">{t.direction === "in" ? "from " : t.direction === "out" ? "to " : "itself "}</span>
                          {t.direction !== "self" && <AccountWho chain={chain} address={t.counterparty} label={t.counterparty_label} short />}
                        </td>
                        <td>
                          <span className="small" title={transferKindHelp(chain, t.kind)}>
                            {transferKindName(chain, t.kind)}
                          </span>
                          <br />
                          <AssetTag chain={chain} asset={t.asset} />
                        </td>
                        <td className="num" data-label="Change">
                          {t.direction === "self" ? (
                            <Amount units={t.amount} asset={t.asset} />
                          ) : (
                            <Amount units={t.direction === "in" ? t.amount : `-${t.amount}`} asset={t.asset} signed />
                          )}
                        </td>
                        <td>
                          <div className="row-actions">
                            <TraceLinks chain={chain} address={shown} t={t} />
                          </div>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
              <ErrorBox error={moreError} />
              {next && (
                <button type="button" className="btn" onClick={() => void more()} disabled={loadingMore} style={{ marginTop: 10 }}>
                  {loadingMore ? "Loading…" : "Show older movements"}
                </button>
              )}
              {!next && rows.length > 0 && <p className="small muted" style={{ marginTop: 8 }}>That is all of its activity.</p>}
            </section>
            <p className="small muted">
              <Id value={shown} copy />
            </p>
          </>
        )}
      </div>
    </div>
  );
}
