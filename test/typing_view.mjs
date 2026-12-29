/** The view must stay at text being typed, though it is not in the PDF yet and its words also
 * occur on another page; and text the PDF shows must not vanish while more is typed. Usage: node test/typing_view.mjs; `LTXP_CHROME`, `LTXP_BIN` as in e2e.mjs.
 * Prints each failure; takes about 10 s. */
import { spawn } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { chromium } from "playwright-core";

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
async function withPreview(browser, source, env, test) {
  const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ltxp-typing-")));
  const file = path.join(dir, "main.tex");
  fs.writeFileSync(file, source);
  const server = spawn(process.env.LTXP_BIN ?? path.resolve(import.meta.dirname, "../target/release/ltxp"), [], { env: { ...process.env, ...env } });
  const page = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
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

const browser = await chromium.launch({ executablePath: process.env.LTXP_CHROME });
try {
  const tests = Object.entries(CASES).map(([name, source]) => [name, () => viewStays(browser, source)]);
  for (const [name, test] of [...tests, ["two people typing", () => textStays(browser)]]) {
    const problem = await test().catch((e) => e.message);
    if (problem) {
      console.log(`FAIL ${name}: ${problem}`);
      process.exitCode = 1;
    }
  }
} finally {
  await browser.close();
}
