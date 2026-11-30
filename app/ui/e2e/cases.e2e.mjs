#!/usr/bin/env node
// Browser checks of case files in mock mode (no network): a trace is saved into a new case
// with a note, a note is written on an address, the saved trace reopens as saved (with what
// was on screen and its record), the case page lists it all, PDF reports of the saved trace
// and of the whole case are made, and a saved trace runs again from its own settings. Run after `npm run build`:  npm run e2e

import { spawn } from "node:child_process";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { readFile, writeFile } from "node:fs/promises";
import { PDFDocument } from "pdf-lib";
import { chromium } from "playwright";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const PORT = 4180;
const BASE = `http://127.0.0.1:${PORT}`;
const TRACE = "txid=fc78327d4e46dac01dc313067b1ac7f274cdb3a07ea9f28f6f71473145f1b264&vout=1&dir=forward&hops=6";

async function waitForServer() {
  for (let i = 0; i < 100; i++) {
    try {
      if ((await fetch(BASE)).ok) return;
    } catch {
      // not up yet
    }
    await new Promise((r) => setTimeout(r, 200));
  }
  throw new Error("vite preview did not start");
}

const server = spawn("npx", ["vite", "preview", "--port", String(PORT), "--strictPort", "--host", "127.0.0.1"], {
  cwd: root,
  stdio: "ignore",
});
const failures = [];
const check = (ok, what) => {
  if (!ok) failures.push(what);
  console.log(`${ok ? "ok  " : "FAIL"} ${what}`);
};
try {
  await waitForServer();
  const browser = await chromium.launch();
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  const errors = [];
  page.on("pageerror", (e) => errors.push(String(e)));
  page.on("console", (m) => {
    if (m.type() === "error") errors.push(m.text());
  });

  // A live trace, with the second lead selected.
  await page.goto(`${BASE}/?mock=1#/trace?${TRACE}&run=1`);
  await page.waitForSelector(".summary-amount", { timeout: 30000 });
  await page.waitForTimeout(600);
  await (await page.$$(".lead"))[1].click();
  await page.waitForTimeout(600);
  const selected = await page.$eval(".details h3", (h) => h.textContent);

  // Save it into a new case with a note.
  await page.getByRole("button", { name: "Save to case…" }).click();
  await page.getByLabel("Name of the new case").fill("Colonial Pipeline ransom");
  await page.getByLabel("Note on this trace (optional)").fill("Affidavit trail");
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await page.waitForSelector("text=Saved in case", { timeout: 5000 });
  check((await page.textContent(".current-case"))?.includes("Colonial Pipeline ransom"), "the new case becomes the current case");

  // A note on the selected address goes into the case, marked as the investigator's own.
  await page.getByRole("button", { name: /^Add a note on this/ }).first().click();
  await page.locator(".own-note textarea").fill("FBI Subject Address");
  await page.getByRole("button", { name: "Save note" }).click();
  await page.waitForSelector(".own-note-text", { timeout: 5000 });
  check((await page.textContent(".own-note"))?.includes("Your note"), "the note shows as the investigator's own");

  // The saved trace reopens as saved: same selection, its record, and no Save button.
  await page.getByRole("link", { name: "Open the saved trace" }).click();
  await page.waitForSelector(".saved-record", { timeout: 10000 });
  await page.waitForSelector(".summary-amount", { timeout: 10000 });
  await page.waitForTimeout(600);
  check((await page.textContent(".saved-record"))?.includes("Saved trace, not updated"), "a saved trace says it is not updated");
  check((await page.$eval(".details h3", (h) => h.textContent)) === selected, "the saved trace opens with the lead that was selected");
  check((await page.$$("text=Save to case…")).length === 0, "a saved trace is not offered for saving again");
  check((await page.inputValue(".side-scroll .note-editor textarea")) === "Affidavit trail", "the trace note is kept");
  check((await page.textContent(".own-note-text")) === "FBI Subject Address", "the address note shows on the saved trace");

  // The report of the saved trace: a PDF that loads, with its pages numbered.
  const pdfOf = async (button) => {
    const [dl] = await Promise.all([page.waitForEvent("download", { timeout: 30000 }), page.getByRole("button", { name: button }).click()]);
    const bytes = await readFile(await dl.path());
    // CT_E2E_PDF_DIR=<folder> keeps the reports, to read them (e.g. with pdftotext).
    if (process.env.CT_E2E_PDF_DIR) await writeFile(join(process.env.CT_E2E_PDF_DIR, dl.suggestedFilename()), bytes);
    return { name: dl.suggestedFilename(), bytes, doc: await PDFDocument.load(bytes) };
  };
  const tracePdf = await pdfOf("Save report (PDF)");
  check(tracePdf.name.endsWith(".pdf") && tracePdf.bytes.subarray(0, 5).toString() === "%PDF-", "a saved trace saves a PDF report");
  check(tracePdf.doc.getPageCount() >= 2 && tracePdf.doc.getTitle() === "Trace report", "the trace report has its pages and title");

  // The case page lists the trace and the note; case notes save.
  await page.getByRole("link", { name: /^Case: Colonial/ }).first().click();
  await page.waitForSelector(".case-trace", { timeout: 5000 });
  check((await page.$$(".case-trace")).length === 1, "the case lists one saved trace");
  check((await page.$$(".case-note")).length === 1, "the case lists one note on an address");
  await page.locator(".note-editor textarea").first().fill("Victim: Colonial Pipeline.\nRecords asked from Exchange X.");
  await page.getByRole("button", { name: "Save note" }).first().click();
  await page.waitForSelector("text=Saved.", { timeout: 5000 });
  await page.reload();
  await page.waitForSelector(".case-trace", { timeout: 5000 });
  check((await page.inputValue(".note-editor textarea")).includes("Records asked"), "case notes are kept");
  const casePdf = await pdfOf("Report (PDF)");
  check(casePdf.name.startsWith("chaintrail-case-") && casePdf.doc.getPageCount() >= 3, "the case saves a PDF report with every trace");
  check(casePdf.doc.getTitle() === "Case report: Colonial Pipeline ransom", "the case report is titled with the case");

  // Run again: the live trace page with the saved settings (6 hops), started at once.
  await page.getByRole("link", { name: "Run again with current data" }).click();
  await page.waitForSelector(".summary-amount", { timeout: 30000 });
  const url = new URL(page.url());
  check(url.hash.includes("hops=6") && url.hash.includes("vout=1"), "running again keeps the saved settings");

  // A narrow window keeps the current case reachable.
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(`${BASE}/?mock=1#/cases`);
  await page.waitForTimeout(500);
  const box = await page.$eval(".current-case", (e) => {
    const r = e.getBoundingClientRect();
    return { right: r.right, width: window.innerWidth };
  });
  check(box.right <= box.width + 1, "the current case fits a narrow window");

  check(errors.length === 0, `no console errors${errors.length ? `: ${errors.slice(0, 2).join(" | ")}` : ""}`);
  await browser.close();
} finally {
  server.kill();
}
if (failures.length) {
  console.error(`\n${failures.length} problem(s):\n- ${failures.join("\n- ")}`);
  process.exit(1);
}
console.log("\nCase checks passed.");
