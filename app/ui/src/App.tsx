import { type FormEvent, useEffect, useState } from "react";
import { call, isMock } from "./api/client";
import type { StatusView } from "./api/types";
import { ErrorBox } from "./components/bits";
import { CaseProvider } from "./components/CaseNotes";
import { useCurrentCase } from "./lib/cases";
import { extractId, formatInt } from "./lib/format";
import { go, href, useRoute } from "./lib/route";
import { AccountAddressView } from "./views/AccountAddressView";
import { AccountTraceView } from "./views/AccountTraceView";
import { AccountTxView } from "./views/AccountTxView";
import { AddressView } from "./views/AddressView";
import { CaseTraceView } from "./views/CaseTraceView";
import { CasesView } from "./views/CasesView";
import { CaseView } from "./views/CaseView";
import { Home } from "./views/Home";
import { LabelsView } from "./views/LabelsView";
import { TraceView } from "./views/TraceView";
import { TxView } from "./views/TxView";

function Logo() {
  return (
    <svg viewBox="0 0 32 32" aria-hidden="true">
      <rect width="32" height="32" rx="7" fill="var(--ink)" />
      <path d="M9 21 L16 11 L23 18.5" fill="none" stroke="var(--surface)" strokeWidth="2.2" strokeLinecap="round" />
      <path d="M16 11 L19.5 24" stroke="var(--muted)" strokeWidth="1.4" strokeLinecap="round" />
      <circle cx="9" cy="21" r="3" fill="var(--surface)" />
      <circle cx="16" cy="11" r="2.5" fill="var(--surface)" />
      <circle cx="23" cy="18.5" r="3.4" fill="var(--amber)" />
      <circle cx="23" cy="18.5" r="1.4" fill="var(--ink)" />
    </svg>
  );
}

export function App() {
  const route = useRoute();
  const [query, setQuery] = useState("");
  const [searchError, setSearchError] = useState<unknown>(null);
  const [status, setStatus] = useState<StatusView | null>(null);
  const current = useCurrentCase();

  useEffect(() => {
    call("status", {}).then(setStatus, () => setStatus(null));
  }, []);

  useEffect(() => setSearchError(null), [route]);

  const search = async (e: FormEvent) => {
    e.preventDefault();
    // Explorer links are accepted: the transaction id or address is taken from them.
    const q = extractId(query);
    if (!q) return;
    setSearchError(null);
    try {
      const r = await call("resolve", { query: q });
      if (r.kind === "transaction") {
        // Bitcoin and Tron ids look alike: the service says which chain has it.
        if (r.chain === "bitcoin") go({ page: "tx", txid: r.txid });
        else go({ page: "atx", chain: r.chain, hash: r.txid });
      } else if (!r.supported) go({ page: "labels", address: r.address });
      else if (r.chain === "bitcoin") go({ page: "address", address: r.address });
      else go({ page: "aaddress", chain: r.chain, address: r.address });
    } catch (err) {
      setSearchError(err);
    }
  };

  let page;
  switch (route.page) {
    case "home":
      page = <Home />;
      break;
    case "address":
      page = <AddressView key={route.address} address={route.address} />;
      break;
    case "tx":
      page = <TxView key={route.txid} txid={route.txid} />;
      break;
    case "trace":
      page = <TraceView params={route.params} />;
      break;
    case "atx":
      page = <AccountTxView key={`${route.chain}:${route.hash}`} chain={route.chain} hash={route.hash} />;
      break;
    case "atrace":
      page = <AccountTraceView key={route.chain} chain={route.chain} params={route.params} />;
      break;
    case "aaddress":
      page = <AccountAddressView key={`${route.chain}:${route.address}`} chain={route.chain} address={route.address} />;
      break;
    case "labels":
      page = <LabelsView key={route.address ?? ""} address={route.address} />;
      break;
    case "cases":
      page = <CasesView />;
      break;
    case "case":
      page = <CaseView key={route.id} id={route.id} />;
      break;
    case "ctrace":
      page = <CaseTraceView key={`${route.id}/${route.trace}`} id={route.id} trace={route.trace} />;
      break;
  }
  const casePage = route.page === "cases" || route.page === "case" || route.page === "ctrace";

  return (
    <div className="app">
      {isMock && (
        <p className="mock-banner" role="note">
          Demo data, no network: recorded Bitcoin traces and recorded court cases on Ethereum and Tron; other
          Ethereum and Tron answers are made-up examples. Any transaction id shows a recorded trace.
        </p>
      )}
      {(status?.warnings?.length ?? 0) > 0 && (
        <div className="mock-banner" role="alert">
          {status!.warnings!.map((w) => (
            <p key={w} style={{ margin: 0 }}>
              {w}
            </p>
          ))}
        </div>
      )}
      <header className="topbar">
        <a className="brand" href={href({ page: "home" })}>
          <Logo />
          ChainTrail
        </a>
        <form className="search" onSubmit={search} role="search">
          <input
            aria-label="Search"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Paste an address or transaction id (Bitcoin, Ethereum, Tron)"
            spellCheck={false}
            autoComplete="off"
          />
          <button className="btn primary" type="submit">
            Look up
          </button>
        </form>
        <nav className="nav" aria-label="Main">
          <a
            href={href({ page: "trace", params: null })}
            aria-current={route.page === "trace" || route.page === "atrace" ? "page" : undefined}
          >
            Trace
          </a>
          <a href={href({ page: "cases" })} aria-current={casePage ? "page" : undefined}>
            Cases
          </a>
          <a href={href({ page: "labels" })} aria-current={route.page === "labels" ? "page" : undefined}>
            Labels
          </a>
        </nav>
        {current && (
          <a
            className="current-case"
            href={href({ page: "case", id: current.id })}
            title="The case new traces and notes go into. Open it to change cases."
          >
            Case: <strong>{current.title}</strong>
          </a>
        )}
        {status && (
          <span className="status" title={`Data from ${status.provider}`}>
            {formatInt(status.labelled_addresses)} labelled addresses
          </span>
        )}
      </header>
      {searchError ? (
        <div style={{ padding: "12px 20px" }}>
          <ErrorBox error={searchError} />
        </div>
      ) : null}
      {/* Notes on addresses and transactions go into the current case; case pages provide
          their own case. */}
      {casePage ? page : <CaseProvider id={current?.id}>{page}</CaseProvider>}
    </div>
  );
}
