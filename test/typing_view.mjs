/** The view must stay at text being typed, though it is not in the PDF yet and its words also
 * occur on another page; and text the PDF shows must not vanish while more is typed. Usage: node test/typing_view.mjs; `LTXP_CHROME`, `LTXP_BIN` as in e2e.mjs.
 * Prints each failure; takes about 20 s. */
import { spawn } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { chromium } from "playwright-core";
import { BIN, CHROME } from "./bin.mjs";

const TYPED = " Ana is typing this sentence.";
const BODY = "The quick brown fox jumps over a lazy dog near the quiet river bank.";
const elsewhere = "\\newpage plain\\newpage plain\\newpage When typing this sentence. another author waits.";
const CASES = {
  "text with SyncTeX records": `\\documentclass{article}
\\begin{document}
plain\\newpage
${BODY}

${elsewhere}
\\end{document}
`,
  "text SyncTeX has no records for": `\\documentclass{article}
\\def\\saved{%
${BODY}
}
\\begin{document}
plain\\newpage
\\saved

${elsewhere}
\\end{document}
`,
};

/** Runs `test(page, send, uri)` with `source` open in ltxp and up to date in a browser. */
async function withPreview(browser, source, env, test, prepare = () => {}) {
  const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ltxp-typing-")));
  const file = path.join(dir, "main.tex");
  fs.writeFileSync(file, source);
  const server = spawn(BIN, [], { env: { ...process.env, ...env } });
  const page = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await prepare(page);
    server.stdin.on("error", () => {}); // its exit is reported below
    const send = (msg) => {
      const body = Buffer.from(JSON.stringify({ jsonrpc: "2.0", ...msg }));
      server.stdin.write(`Content-Length: ${body.length}\r\n\r\n`);
      server.stdin.write(body);
    };
    server.stdout.resume();
    const url = new Promise((ok, fail) => {
      let log = "";
      server.on("exit", () => fail(new Error(`ltxp ended: ${log}`)));
      server.stderr.on("data", (c) => {
        log += c;
        const m = /viewer at (\S+)/.exec(log);
        if (m) ok(m[1]);
      });
    });
    const uri = pathToFileURL(file).href;
    send({ id: 1, method: "initialize", params: { capabilities: {}, initializationOptions: { openBrowser: false } } });
    send({ method: "initialized", params: {} });
    send({ method: "textDocument/didOpen", params: { textDocument: { uri, languageId: "latex", version: 1, text: source } } });
    await page.goto(await url);
    await upToDate(page);
    return await test(page, send, uri);
  } finally {
    await page.close();
    if (server.exitCode === null && server.signalCode === null) {
      const exit = once(server, "exit");
      server.kill();
      await exit;
    }
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

const upToDate = (page) => page.waitForFunction(() => document.getElementById("status").textContent === "up to date", null, { timeout: 30000 });

function insert(send, uri, version, at, text) {
  send({ method: "textDocument/didChange", params: { textDocument: { uri, version }, contentChanges: [{ range: { start: at, end: at }, text }] } });
}

/** Types `TYPED` after `BODY` in `source` and returns what is wrong, or null. */
const viewStays = (browser, source) =>
  withPreview(browser, source, {}, async (page, send, uri) => {
    const line = source.split("\n").indexOf(BODY);
    const cursor = (character) => send({ method: "ltxp/cursor", params: { textDocument: { uri }, position: { line, character } } });
    cursor(BODY.length);
    const onPage2 = () => page.waitForFunction(() => document.querySelector('[data-page="2"] .marker.caret'), null, { timeout: 10000 });
    await onPage2();
    await page.evaluate(() => {
      window.tops = [];
      addEventListener("scroll", () => tops.push(scrollY));
    });
    const top = await page.evaluate(() => scrollY);
    const end = { line, character: BODY.length };
    insert(send, uri, 2, end, TYPED);
    cursor(BODY.length + TYPED.length);
    // someone else adds lines above; the editor sends no new cursor for that
    insert(send, uri, 3, { line: 1, character: 0 }, "% a note\n% another\n");
    await page.waitForFunction((typed) => document.querySelector('[data-page="2"] .textLayer').textContent.replace(/\s/g, "").includes(typed), "Anaistyping", { timeout: 20000 });
    await upToDate(page);
    await new Promise((r) => setTimeout(r, 1000));
    const tops = await page.evaluate(() => tops);
    if (tops.some((t) => Math.abs(t - top) > 350)) return `the view left ${top}: ${tops}`;
    const seen = await page.evaluate(() => {
      const r = document.querySelector('[data-page="2"] .marker.caret')?.getBoundingClientRect();
      return r && r.top >= 0 && r.bottom <= innerHeight;
    });
    return seen ? null : "the cursor's mark is not in view";
  });

/** Served as pdf.js: while `holdPage` is a page number, reading that page's text, other than to
 * draw it, takes until its PDF is replaced and then fails, as it can on a slow machine. */
const HOLDING_PDFJS = `
import * as real from "/pdf.mjs?real";
export * from "/pdf.mjs?real";
window.nHeld = 0;
window.nReleased = 0;
export function getDocument(options) {
  return { promise: real.getDocument(options).promise.then((doc) => {
    const held = [];
    const getPage = doc.getPage.bind(doc);
    const destroy = doc.destroy.bind(doc);
    doc.getPage = async (i) => {
      const page = await getPage(i);
      const drawing = new Error().stack.includes("renderPage");
      return drawing || i !== window.holdPage ? page : { getTextContent: () => new Promise((_, fail) => { held.push(fail); window.nHeld++; }) };
    };
    doc.destroy = () => {
      for (const fail of held) fail(new Error("PDF replaced"));
      window.nReleased += held.length;
      return destroy();
    };
    return doc;
  }) };
}`;

/** A PDF replaced while the viewer reads it must not put the cursor's mark on another page. */
const markStays = (browser) => {
  const source = CASES["text with SyncTeX records"];
  const lines = source.split("\n");
  return withPreview(browser, source, {}, async (page, send, uri) => {
    const line = lines.indexOf(BODY);
    const cursor = (character) => send({ method: "ltxp/cursor", params: { textDocument: { uri }, position: { line, character } } });
    insert(send, uri, 2, { line, character: BODY.length }, TYPED);
    cursor(BODY.length + TYPED.length);
    const page2Has = (word) => page.waitForFunction((w) => {
      const el = document.querySelector('[data-page="2"]');
      return el.querySelector(".marker.caret") && el.querySelector(".textLayer").textContent.includes(w);
    }, word, { timeout: 20000 });
    await page2Has("Ana");
    await upToDate(page);
    await new Promise((r) => setTimeout(r, 1000));
    // someone else writes below on the same page, which redraws it and places the mark again
    await page.evaluate(() => {
      window.holdPage = 2;
      window.elsewhere = new Set();
      new MutationObserver(() => {
        for (const m of document.querySelectorAll(".marker")) if (m.closest(".page").dataset.page !== "2") elsewhere.add(m.closest(".page").dataset.page);
      }).observe(document.getElementById("pages"), { childList: true, subtree: true });
    });
    insert(send, uri, 3, { line: line + 1, character: 0 }, "\nBelow.\n");
    await page.waitForFunction(() => nHeld > 0 && document.querySelector('[data-page="2"] .textLayer').textContent.includes("Below"), null, { timeout: 20000 });
    await upToDate(page);
    await new Promise((r) => setTimeout(r, 1000));
    // an edit on the last page replaces the PDF without redrawing this one
    await page.evaluate(() => (window.holdPage = 0));
    insert(send, uri, 4, { line: lines.length - 2 + 2, character: 0 }, "z");
    await page.waitForFunction(() => nReleased === nHeld, null, { timeout: 20000 });
    await upToDate(page);
    await new Promise((r) => setTimeout(r, 1000));
    const wrong = await page.evaluate(() => [...elsewhere].join());
    return wrong ? `the cursor's mark went to page ${wrong}` : null;
  }, (page) => page.route("**/pdf.mjs", (route) => route.fulfill({ contentType: "text/javascript", body: HOLDING_PDFJS })));
};

/** Two people type at once, on pages 41 and 60: the first partial PDF after an edit on page 41
 * ends before page 60, which must still show the edits it had. */
const textStays = (browser) => {
  // slow pages, so page 60 comes late after an edit on page 41, and the complete PDF after both
  const slow = "\\count255=0 \\loop\\advance\\count255 1 \\ifnum\\count255<100000 \\repeat ";
  const lines = Array.from({ length: 200 }, (_, i) => `Page ${i + 1} text.${i > 40 ? slow : ""}\\newpage`);
  const source = ["\\documentclass{article}", "\\begin{document}", ...lines, "\\end{document}", ""].join("\n");
  return withPreview(browser, source, {}, async (page, send, uri) => {
    await page.evaluate(() => document.querySelector('[data-page="60"]').scrollIntoView());
    await page.waitForFunction(() => document.querySelector('[data-page="60"] .textLayer'), null, { timeout: 10000 });
    await page.evaluate(() => {
      window.longest = 0;
      window.lost = 0;
      const el = document.querySelector('[data-page="60"]');
      new MutationObserver(() => {
        const n = (el.querySelector(".textLayer")?.textContent.match(/z/g) ?? []).length;
        if (n < longest) lost++;
        longest = Math.max(longest, n);
      }).observe(el, { childList: true });
    });
    for (let i = 0; i < 10; i++) {
      insert(send, uri, 2 + i, { line: i % 2 ? 2 + 40 : 2 + 59, character: 0 }, "z");
      await new Promise((r) => setTimeout(r, 600));
    }
    await page.waitForFunction(() => longest === 5, null, { timeout: 20000 });
    const lost = await page.evaluate(() => lost);
    return lost ? `typed text vanished ${lost} times` : null;
  });
};

const browser = await chromium.launch({ executablePath: CHROME });
try {
  const tests = Object.entries(CASES).map(([name, source]) => [name, () => viewStays(browser, source)]);
  for (const [name, test] of [...tests, ["a PDF replaced while it is read", () => markStays(browser)], ["two people typing", () => textStays(browser)]]) {
    const problem = await test().catch((e) => e.message);
    if (problem) {
      console.log(`FAIL ${name}: ${problem}`);
      process.exitCode = 1;
    }
  }
} finally {
  await browser.close();
}
