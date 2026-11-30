# 0014: PDF reports

**Status:** Accepted (2026-11-30)

## Context
Investigators file their findings: with a records request to an exchange, in a case
file, with a court. Phase 3 asks for a PDF report and Phase 5 for report export with path,
amounts, evidence and confidence. A report must cover one trace and a whole case (ADR-0013):
what was traced and how, every lead with its amount, confidence and basis, its path, what the
trace was made with (time, data source, chain tip, label data), and the investigator's notes.
It must never present an inference or a label as a fact (ADR-0005), must work offline in the
desktop app and the browser mode alike (ADR-0010), and may only use dependencies with
permissive licences (ADR-0007).

## Decision

### Made in the UI, from the same model as the screen
The report is made in the UI (`app/ui/src/lib/report.ts` for what it says, `pdf.ts` for
the pages, `pdfExport.ts` to save it), from the trace model the board, the CSV and the PNG
use (`model.ts`), with the same wording (`describeClaim`, `amountBasis`, `settingsText`,
`partialNotes`). A report made in Rust would need all of that wording written a second time,
and two wordings drift: the screen and the paper must never say different things about a
lead. The service is not involved beyond the commands that already exist (`case_get`,
`case_trace`); the report is saved like the other exports (the desktop save dialog, or a
browser download).

### What it says
- **A trace:** what was traced (direction, chain, start, traced amount, allocation rule,
  every setting); the record (when, ChainTrail version, data source, cache, the chain tip,
  the as-of block if any, the label data digest and every pack with its file and SHA3-256);
  the accounting (leads + fees + small branches = the traced amount, or why not under
  Poison); a table of every lead, largest first, with amount, share, confidence and basis;
  then each lead in full: how it is known (on-chain fact, inferred by a named heuristic with
  its evidence, or a label with its source), what its amount rests on (on-chain or an
  allocation, with the rule-independent lower bound where known), and its path transaction
  by transaction; the labels seen on the way; the notes.
- **A case:** the case's facts and notes, a table of its saved traces, then every saved
  trace as above (each from a new page, as it was found, with its saving time and note); a
  trace that cannot be read is listed as such, never left out; then every note on addresses
  and transactions.
- **Every report** starts with how to read it (leads are not proof; facts, inferences and
  labels; amounts and allocations; the investigator's notes) and every page ends with the
  title, when it was made, the same reminder and "Page n of N".
- **The investigator's notes** are set apart in a box and labelled "Investigator's note: the
  investigator's own words, not from the blockchain or a label source", with what they are
  about (the case, the trace, an address or transaction).

### How it is made
- **pdf-lib** 1.17.1 with **@pdf-lib/fontkit** 1.1.1 (both MIT; their dependencies MIT,
  Zlib, 0BSD), loaded only when a report is made (a separate chunk, about 1.3 MB).
- **Fonts:** the app's Atkinson Hyperlegible Next and Mono (SIL OFL 1.1, allowed for fonts by
  ADR-0007), embedded as subsets. They are bundled into the report chunk as data, so the
  desktop app (whose content security policy allows no file or network reads) needs nothing
  else. The font package splits each typeface by alphabet (Latin, Latin Extended), so every
  character is set in the first of them that has it.
- **No character is dropped.** A few symbols the typefaces lack are written in ASCII ("→" as
  "->", "≥" as ">="); any other character they cannot show (another script in a note) is
  written as its code point ("U+4E2D"), and the report says so at its end. The app and the
  case file keep the text exactly as written.
- A4 pages; tables repeat their header on each page; a row that fits a page is never split.

## Consequences
- The PDF and the screen cannot disagree about a lead: they are made from one model with one
  set of wording; tests check that every lead's basis, evidence and path are in the report
  and that no inference or label is called a fact (`report.test.ts`), and the browser checks
  (`e2e/cases.e2e.mjs`) save both reports from the real pages.
- Notes in scripts outside Latin and Latin Extended print as code points. Embedding fonts for
  every script would make the app much larger; the case file keeps the exact text.
- The report is text and tables, not the graph: the graph's PNG export stays the picture of
  it (the report lists every lead and path in full, which the picture cannot).
- XLSX export (Phase 5) is not part of this decision; the CSV covers spreadsheets today.
