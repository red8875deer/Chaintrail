// The cases on this computer: open one, start one, or import one from a case file.

import { type FormEvent, useState } from "react";
import { call } from "../api/client";
import { ErrorBox, Loading, useLoad } from "../components/bits";
import { setCurrentCase, useCurrentCase } from "../lib/cases";
import { formatInt, formatUtc } from "../lib/format";
import { go, href } from "../lib/route";

/** Largest case file read for an import (bytes). */
const MAX_IMPORT = 256 * 1024 * 1024;

export function CasesView() {
  const [reloads, setReloads] = useState(0);
  const list = useLoad(() => call("case_list", {}), [reloads]);
  const current = useCurrentCase();
  const [title, setTitle] = useState("");
  const [createError, setCreateError] = useState<unknown>(null);
  const [importNote, setImportNote] = useState("");
  const [importError, setImportError] = useState<unknown>(null);

  const create = async (e: FormEvent) => {
    e.preventDefault();
    setCreateError(null);
    try {
      const c = await call("case_create", { title });
      setCurrentCase({ id: c.id, title: c.title });
      go({ page: "case", id: c.id });
    } catch (err) {
      setCreateError(err);
    }
  };

  const importFile = async (file: File | undefined) => {
    if (!file) return;
    setImportError(null);
    setImportNote("");
    if (file.size > MAX_IMPORT) {
      setImportError(new Error("That file is too large to be a ChainTrail case file."));
      return;
    }
    setImportNote(`Reading ${file.name}…`);
    try {
      let bundle: unknown;
      try {
        bundle = JSON.parse(await file.text());
      } catch {
        throw new Error("That file is not a ChainTrail case file (it is not JSON).");
      }
      const c = await call("case_import", { bundle });
      setImportNote("");
      setCurrentCase({ id: c.id, title: c.title });
      go({ page: "case", id: c.id });
    } catch (err) {
      setImportNote("");
      setImportError(err);
    }
  };

  return (
    <div className="page">
      <div className="page-inner">
        <header style={{ display: "grid", gap: 8 }}>
          <h1>Cases</h1>
          <p className="muted" style={{ maxWidth: "70ch" }}>
            A case keeps an investigation together: traces as they were found (with the chain height and label data
            each one used), your notes on the case, and your notes on addresses and transactions. Cases are kept on
            this computer; export one to keep it with other records or open it on another computer.
          </p>
        </header>

        <section className="panel" style={{ display: "grid", gap: 12 }}>
          <div className="panel-head" style={{ marginBottom: 0 }}>
            <h2>Your cases</h2>
            <button type="button" className="btn subtle" onClick={() => setReloads((n) => n + 1)}>
              Refresh
            </button>
          </div>
          {list.loading && <Loading what="Loading cases…" />}
          <ErrorBox error={list.error} />
          {list.data && list.data.cases.length === 0 && (
            <p className="muted">No cases yet. Start one below, or save a trace into a new case from its results.</p>
          )}
          {list.data && list.data.cases.length > 0 && (
            <div className="table-scroll">
              <table className="ledger">
                <thead>
                  <tr>
                    <th>Case</th>
                    <th className="num">Traces</th>
                    <th className="num">Notes on addresses and transactions</th>
                    <th>Last changed (UTC)</th>
                    <th>Started (UTC)</th>
                  </tr>
                </thead>
                <tbody>
                  {list.data.cases.map((c) => (
                    <tr key={c.id}>
                      <td>
                        <a href={href({ page: "case", id: c.id })}>{c.title}</a>
                        {current?.id === c.id && <span className="small muted"> (current)</span>}
                      </td>
                      <td className="num">{formatInt(c.traces)}</td>
                      <td className="num">{formatInt(c.annotations)}</td>
                      <td>{formatUtc(c.updated_at)}</td>
                      <td>{formatUtc(c.created_at)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
          {list.data && list.data.problems.length > 0 && (
            <div className="error" role="alert">
              {list.data.problems.map((p) => (
                <p key={p} style={{ margin: 0 }}>
                  {p}
                </p>
              ))}
            </div>
          )}
          {list.data && <p className="small muted">Kept in {list.data.folder}</p>}
        </section>

        <section className="panel" style={{ display: "grid", gap: 12 }}>
          <h2>Start a case</h2>
          <form onSubmit={create} className="actions" style={{ alignItems: "flex-end" }}>
            <label className="field" style={{ flex: "1 1 320px" }}>
              <span>Name</span>
              <input value={title} onChange={(e) => setTitle(e.target.value)} placeholder="e.g. Exchange hack, March 2026" maxLength={200} required />
            </label>
            <button className="btn primary" type="submit">
              Start case
            </button>
          </form>
          <ErrorBox error={createError} />
        </section>

        <section className="panel" style={{ display: "grid", gap: 12 }}>
          <h2>Import a case file</h2>
          <p className="muted small">
            A case exported from ChainTrail (“Export case file” on a case). It is added as a new case; nothing here is
            replaced.
          </p>
          <label className="field">
            <span>Case file (.json)</span>
            <input
              type="file"
              accept=".json,application/json"
              onChange={(e) => {
                void importFile(e.target.files?.[0]);
                e.target.value = "";
              }}
            />
          </label>
          {importNote && (
            <p className="small" role="status">
              {importNote}
            </p>
          )}
          <ErrorBox error={importError} />
        </section>
      </div>
    </div>
  );
}
