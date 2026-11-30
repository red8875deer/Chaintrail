# 0013: Case files

**Status:** Accepted (2026-11-29)

## Context
An investigation is more than one trace: several traces (forward, backward, continuations),
the investigator's notes on the case, and notes on particular addresses and transactions
("victim's wallet", "records asked from Exchange X on 2 November"). Until now a trace lived
only in the window that ran it, and an export was a loose file with no notes. Phase 3 asks
for saving and reopening an investigation with notes; Phase 5 asks that a trace can be
reproduced (the block heights and label data it used). Both must hold under the project's
constraints: one person, one computer, no server (ADR-0001), the same commands in the
desktop app and the browser mode (ADR-0010), and never presenting an inference or a note as
a fact (ADR-0005).

## Decision

### Where cases live
Cases are **folders of JSON files in the app's data folder** (`<app data>/cases/<id>/`),
kept by `ct-service` (`cases.rs`), not in the SQLite cache. The cache is disposable (a
damaged cache is moved aside and rebuilt); a case is the user's own work and must never be.
JSON files can be read without ChainTrail, backed up with the rest of the user's files, and
one damaged case does not affect the others.

- `case.json`: title, notes, a summary of each saved trace (with the request that made it)
  and the notes on addresses and transactions. Rewritten atomically (temporary file, sync,
  rename); the previous version is kept as `case.json.bak`.
- `traces/t<n>.json`: one saved trace, written once: the request, the result exactly as the
  engine returned it (with its data record, below) and what was on screen (selected lead,
  hidden flows, open groups). Trace numbers are never reused in a case.

Every file says what it is (`format`) and its `version`. A file with a newer version is
listed as a problem and neither read nor changed. A case that cannot be read is listed with
the reason, never hidden.

The service never writes outside the cases folder: case ids and trace ids are checked as
plain folder and file names. Moving a case to another computer or keeping it with other
records goes through **export** (one JSON file with the case and all its traces) and
**import** (always a new case; an import never replaces one, and every trace and note in it
is checked as if it were saved here). In the desktop app the export goes through the save
dialog; in the browser it is a download. The service itself writes no file the user picks.

### Changes from two windows
Two windows (or the desktop app and `chaintrail serve`) can have the same case open. Every
change holds the case's lock file while it reads, changes and writes `case.json`, so nothing
is lost between them. An edit of a note carries the text it started from; if the stored text
differs, the change is refused with the new error kind `conflict` (HTTP 409) and the editor
keeps the user's text and offers the other version. Adding a trace needs no such check.

### What a saved trace is
A saved trace is a **record of what was found then**. It is shown with the same board as a
live trace, under a banner saying it is not updated, with when it ran, the chain tip and the
label data it used. "Run again with current data" starts a new live trace from the saved
request; the saved one never changes. Only its title, note and saved screen state can be
edited.

### Every trace records what it was made with
`TraceView` and `AccountTraceView` gain `data` (TRACING.md §1): the app version, the traced
chain's data source, whether the local cache was used, the **chain tip when the trace
finished** (nothing it read is in a later block) and the **label data**: each pack's id,
date, label count, origin (built-in, user or extra folder; file name only, never a path, as
case files and reports may be shared; a built-in pack names its file in `data/labels`) and the **SHA3-256 of the pack file**, plus one digest
over all packs. Anyone can check a pack's digest against its file (`openssl dgst -sha3-256`),
and the overall digest tells two label sets apart. Exports (JSON, CSV, PNG) take these from
the trace's record, not from the app's state at export time.

### Notes
Notes are plain text in the investigator's words: case notes, a note per saved trace, and
notes on addresses and transactions (normalised as trace reports write them, so a note is
found from any trace in the case). They are shown marked as the investigator's own, apart
from labels and inferences, and the trace engine never reads them: a note does not stop or
change a trace (a user label does that, ADR-0008). Text is bounded and refuses control and
text-direction override characters (joiners, which some scripts need, are allowed).

### The current case
The case last opened or saved into is the **current case**, remembered in the window's local
storage only: "Save to case" offers it first, notes written from a trace's details go into
it, and the top bar names it.

## Consequences
- "Run again with current data" uses today's data; "Run again as of block N" ignores every
  transaction after the saved trace's recorded tip (TRACING.md §1, "As of a block"). Address
  activity counts, contract checks and labels are still those current when it runs, so an
  as-of run can differ from the saved one where a wallet became busy or a label changed since;
  the label digest shows the latter.
- Saved traces can be large (megabytes for big graphs). `chaintrail serve` accepts request
  bodies up to 256 MiB for saving and importing; a case holds at most 500 traces.
- Deleting a case deletes its folder (after a confirmation in the UI that suggests exporting
  it first); there is no recycle bin.
- Traces recorded before this change (UI fixtures, older exports) have no `data`; they still
  open, and say that the record is missing.
