/** End-to-end test with real Neovim, real `ltxp`, and real Chromium; prints only failures and
 * a summary. Usage: node test/e2e.mjs [TEX_FILE] (default: generated 200-section doc). */
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { chromium } from "playwright-core";
import { BIN, CHROME } from "./bin.mjs";

const ROOT = path.resolve(import.meta.dirname, "..");
const N_CLICKS = Number(process.env.LTXP_E2E_CLICKS ?? 40);
/** Word prefix to click and search, e.g. `qf` for footnote words in test/footnote. */
const W = process.env.LTXP_E2E_WORD ?? "q";
const N_FORWARD = Number(process.env.LTXP_E2E_FORWARD ?? 20);
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "ltxp-e2e-"));
const sock = path.join(tmp, "nvim.sock");
let texFile = process.argv[2];
if (!texFile) {
  texFile = path.join(tmp, "main.tex");
  execFileSync("python3", [path.join(ROOT, "test/gen_doc.py"), texFile, "200"]);
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const failures = [];
const fail = (m) => {
  failures.push(m);
  console.log("FAIL", m);
};

fs.writeFileSync(path.join(tmp, "init.lua"), `
vim.opt.rtp:prepend(${JSON.stringify(path.join(ROOT, "editors/nvim"))})
vim.ui.open = function(url) vim.g.ltxp_url = url; return nil, nil end
require("ltxp").setup({ cmd = { ${JSON.stringify(BIN)} } })
`);
const nvimProc = spawn("nvim", ["--headless", "-n", "--listen", sock, "-u", path.join(tmp, "init.lua"), texFile], {
  stdio: ["ignore", "ignore", fs.openSync(path.join(tmp, "nvim.err"), "w")],
});
const lua = (code) => JSON.parse(execFileSync("nvim", ["--server", sock, "--remote-expr", `json_encode(luaeval(${JSON.stringify(code)}))`]).toString());
const keys = (k) => execFileSync("nvim", ["--server", sock, "--remote-send", k]);

async function waitFor(fn, ms, what) {
  const t0 = Date.now();
  while (Date.now() - t0 < ms) {
    try {
      const v = await fn();
      if (v) return v;
    } catch {}
    await sleep(20);
  }
  throw new Error(`timeout: ${what}`);
}

await waitFor(() => fs.existsSync(sock) && lua("vim.bo.filetype") === "tex", 20000, "nvim up");
await sleep(1500);
if (lua("#(vim.lsp.get_clients or vim.lsp.get_active_clients)()") !== 0) fail("ltxp started without :LtxpPreview");
// the preview must open at the cursor: put it on a line far into the file first
const startLine = Math.floor(lua("vim.api.nvim_buf_line_count(0)") * 0.8);
const startWord = fs.readFileSync(texFile, "utf8").split("\n")[startLine - 1].match(/(?<![\\A-Za-z])[A-Za-z]{5,}/)?.[0];
lua(`vim.api.nvim_win_set_cursor(0, {${startLine}, 0})`);
keys(":LtxpPreview<CR>");
const url = await waitFor(() => lua("vim.g.ltxp_url"), 20000, "viewer url");
const browser = await chromium.launch({ executablePath: CHROME });
const page = await browser.newPage({ viewport: { width: 1000, height: 1200 } });
if (process.env.LTXP_E2E_DEBUG) {
  page.on("pageerror", (e) => console.log("PAGEERROR", e.message));
  page.on("console", (m) => m.type() === "error" || m.type() === "warning" ? console.log("CONSOLE", m.text()) : null);
}
await page.goto(url);
await page.waitForFunction(() => document.getElementById("status").textContent === "up to date", null, { timeout: 60000 });
const lines = fs.readFileSync(texFile, "utf8").split("\n");
if (startWord) {
  const opened = await page.waitForFunction((w) => {
    const mk = document.querySelector(".marker");
    if (!mk) return false;
    const r = mk.getBoundingClientRect();
    return r.top >= 0 && r.bottom <= innerHeight && [...mk.parentElement.querySelectorAll(".textLayer span")].some((s) => s.textContent.includes(w));
  }, startWord, { timeout: 15000 }).then(() => true, () => false);
  if (!opened) fail(`preview did not open at the cursor (line ${startLine}, "${startWord}")`);
}

/** Words to click and search: `W`-prefixed made-up words, or with `LTXP_E2E_UNIQUE=1` (real
 * papers) lowercase words of 6+ letters occurring once in all `.tex` files under
 * `LTXP_E2E_ROOT` (default: the file's folder) and once in the PDF. */
let WORD = `${W}[a-z]{3,}`;
if (process.env.LTXP_E2E_UNIQUE) {
  const count = (text, m = new Map()) => {
    for (const w of text.match(/(?<![A-Za-z])[a-z]{6,}(?![A-Za-z])/g) ?? []) m.set(w, (m.get(w) ?? 0) + 1);
    return m;
  };
  const root = process.env.LTXP_E2E_ROOT ?? path.dirname(texFile);
  const src = new Map();
  for (const f of fs.readdirSync(root, { recursive: true })) if (String(f).endsWith(".tex")) count(fs.readFileSync(path.join(root, String(f)), "utf8"), src);
  const pdfUrl = await page.evaluate(async () => {
    const r = await fetch("/events");
    const reader = r.body.getReader();
    let t = "";
    while (!/"kind":"done"/.test(t)) t += new TextDecoder().decode((await reader.read()).value);
    reader.cancel();
    return JSON.parse(t.split("\n").filter((l) => l.includes('"kind":"done"')).at(-1).slice(6)).url;
  });
  const pdf = Buffer.from(await page.evaluate(async (u) => [...new Uint8Array(await (await fetch(u)).arrayBuffer())], pdfUrl));
  const inPdf = count(execFileSync("pdftotext", ["-", "-"], { input: pdf }).toString());
  const uniq = [...src].filter(([w, n]) => n === 1 && inPdf.get(w) === 1).map(([w]) => w);
  WORD = `(?:${uniq.join("|")})`;
}
const WORD_RE = `(?<![A-Za-z])${WORD}(?![A-Za-z])`;

/** Source position of q-word `w` (0-based line, col), or null if not unique. */
function wordPos(w) {
  const re = new RegExp(`(?<![a-z])${w}(?![a-z])`);
  const hits = [];
  lines.forEach((l, i) => {
    const m = re.exec(l);
    if (m) hits.push({ line: i, col: m.index });
  });
  return hits.length === 1 ? hits[0] : null;
}

// typing latency: after reruns settle, type on a mid-document line; time each keystroke
// until the viewer shows it
const status = () => page.evaluate(() => document.getElementById("status").textContent);
for (let last = "", same = 0; same < 15; await sleep(200)) {
  const s = await status();
  same = s === last ? same + 1 : 0;
  last = s;
}
const editLine = Math.max(0, lines.findIndex((l, i) => i > lines.length * 0.6 && /^[a-z]{3,} [a-z]/.test(l)), lines.findIndex((l) => /^[A-Za-z]{3,} [a-z]/.test(l)));
lua(`vim.api.nvim_win_set_cursor(0, {${editLine + 1}, 0})`);
await page.waitForFunction(() => document.querySelector(".marker"), null, { timeout: 10000 }).catch(() => fail("forward reveal before edit"));
keys("Izz");
const latenciesMs = [];
let typed = "zz";
for (const ch of "editxyz") {
  typed += ch;
  const t = Date.now();
  keys(ch);
  await page.waitForFunction((w) => [...document.querySelectorAll(".textLayer")].some((t) => t.textContent.includes(w)), typed, { timeout: 20000, polling: 5 });
  latenciesMs.push(Date.now() - t);
}
keys(" <Esc>");
lines[editLine] = typed + " " + lines[editLine];
const latencyMs = latenciesMs.join(",");

// inverse search: click on random characters of random words on rendered pages
let exact = 0, sameLine = 0, tried = 0;
for (let c = 0; c < N_CLICKS; c++) {
  const pick = await page.evaluate(([seed, WORD_RE]) => {
    const vis = [...document.querySelectorAll(".page")].filter((p) => {
      const r = p.getBoundingClientRect();
      return r.bottom > 0 && r.top < innerHeight && p.querySelector(".textLayer span");
    });
    const has = (v) => [...v.querySelectorAll(".textLayer span")].filter((s) => new RegExp(WORD_RE).test(s.textContent));
    const withWords = vis.filter((v) => has(v).length);
    if (!withWords.length) return null;
    const p = withWords[seed % withWords.length];
    const spans = has(p);
    if (!spans.length) return null;
    const s = spans[(seed * 7919) % spans.length];
    const words = [...s.textContent.matchAll(new RegExp(WORD_RE, "g"))];
    const m = words[(seed * 31) % words.length];
    const k = 1 + (seed % (m[0].length - 1));
    const r = document.createRange();
    r.setStart(s.firstChild, m.index + k);
    r.setEnd(s.firstChild, m.index + k + 1);
    const rect = r.getBoundingClientRect();
    if (rect.top < 0 || rect.bottom > innerHeight) return null;
    return { word: m[0], k, x: rect.left + 1, y: rect.top + rect.height / 2 };
  }, [c * 104729 + 17, WORD_RE]);
  if (!pick) continue;
  const want = wordPos(pick.word);
  if (!want) continue;
  tried++;
  lua(`vim.api.nvim_win_set_cursor(0, {1, 0})`);
  await page.mouse.click(pick.x, pick.y);
  const got = await waitFor(() => {
    const [l, col] = lua("vim.api.nvim_win_get_cursor(0)");
    return l !== 1 || col !== 0 ? { line: l - 1, col } : null;
  }, 3000, "cursor jump").catch(() => null);
  if (got && got.line === want.line && got.col === want.col + pick.k) exact++;
  else if (got && got.line === want.line) {
    sameLine++;
    fail(`click ${pick.word}[${pick.k}] -> col ${got.col}, want ${want.col + pick.k} (line ${want.line + 1})`);
  } else fail(`click ${pick.word}[${pick.k}] -> ${JSON.stringify(got)}, want ${JSON.stringify(want)}`);
  if (c % 10 === 9) await page.mouse.wheel(0, 3000), await sleep(400);
}

// forward search: put the editor cursor on a word character, check the caret marker lands on it
// A caret must be exactly on the character; a box (no confident match) is allowed but counted.
let fwdExact = 0, fwdTried = 0, fwdBox = 0;
await sleep(2000); // let reveals from the typing above land
const fwdCands = lines.flatMap((l, i) => (i < 3 || l.trimStart().startsWith("%") ? [] : [...l.matchAll(new RegExp(`(?<![A-Za-z\\\\{])${WORD}(?![A-Za-z])`, "g"))].map((m) => ({ li: i, m }))));
// Distinct positions only: moving the cursor to where it already is sends no event.
const fwdPicks = [...new Set([...Array(N_FORWARD).keys()].map((c) => Math.floor(((c + 0.5) / N_FORWARD) * fwdCands.length)))].filter((i) => i < fwdCands.length);
for (const pickIdx of fwdPicks) {
  const { li, m } = fwdCands[pickIdx];
  const col = m.index + 2;
  fwdTried++;
  await sleep(300); // let a reveal still in flight land before clearing
  await page.evaluate(() => document.querySelectorAll(".marker").forEach((x) => x.remove()));
  lua(`vim.api.nvim_win_set_cursor(0, {${li + 1}, ${col}})`);
  const tFwd = Date.now();
  const ok = await page.waitForFunction((w) => {
    if (document.querySelector(".marker.box")) return "box";
    const mk = document.querySelector(".marker.caret");
    if (!mk) return null;
    const mr = mk.getBoundingClientRect();
    for (const s of mk.parentElement.querySelectorAll(".textLayer span")) {
      const i = s.textContent.search(new RegExp(`(?<![A-Za-z])${w}(?![A-Za-z])`));
      if (i < 0) continue;
      const r = document.createRange();
      r.setStart(s.firstChild, i + 2);
      r.setEnd(s.firstChild, i + 3);
      const cr = r.getBoundingClientRect();
      return Math.abs(cr.left - mr.left) < 2 && Math.abs(cr.top - mr.top) < 4 ? "ok" : `off by ${(mr.left - cr.left).toFixed(1)},${(mr.top - cr.top).toFixed(1)}`;
    }
    return "word not on marker page";
  }, m[0], { timeout: Number(process.env.LTXP_E2E_FWD_MS ?? 5000) }).then((h) => h.jsonValue()).catch(() => "no marker");
  if (ok === "ok") fwdExact++;
  else if (ok === "box") fwdBox++;
  else fail(`forward ${m[0]}[2] line ${li + 1}: ${ok} after ${Date.now() - tFwd} ms`);
}

// end of a paragraph: the caret must be right after its last printed character
const endLine = lines.findIndex((l, i) => i > 3 && !/[\\%$]/.test(l) && new RegExp(`(?<![A-Za-z])${WORD}\\.?$`).test(l) && lines[i + 1]?.trim() === "");
if (endLine >= 0) {
  const [w] = new RegExp(`${WORD}\\.?$`).exec(lines[endLine]);
  lua(`vim.api.nvim_win_set_cursor(0, {${endLine + 1}, 0})`);
  await sleep(500);
  await page.evaluate(() => document.querySelectorAll(".marker").forEach((x) => x.remove()));
  keys("A");
  const at = await page.waitForFunction((w) => {
    const mk = document.querySelector(".marker");
    if (!mk) return null;
    if (!mk.classList.contains("caret")) return "a box";
    const mr = mk.getBoundingClientRect();
    for (const s of mk.parentElement.querySelectorAll(".textLayer span:not(:has(span))")) {
      const i = s.textContent.indexOf(w);
      if (i < 0) continue;
      const r = document.createRange();
      r.setStart(s.firstChild, i + w.length - 1);
      r.setEnd(s.firstChild, i + w.length);
      const cr = r.getBoundingClientRect();
      return Math.abs(cr.right - mr.left) < 2 && Math.abs(cr.top - mr.top) < 4 ? "ok" : `off by ${(mr.left - cr.right).toFixed(1)},${(mr.top - cr.top).toFixed(1)}`;
    }
    return "word not on marker page";
  }, w, { timeout: 5000 }).then((h) => h.jsonValue()).catch(() => "no marker");
  keys("<Esc>");
  if (at !== "ok") fail(`end of paragraph "${w}" line ${endLine + 1}: ${at}`);
  else console.log("end of paragraph: ok");
}

// math: cursor inside `$...$`; the caret must sit at the edge of the word just before or just
// after the formula, on its line (`LTXP_E2E_MATH=1`, for test/math)
let mathOk = 0, mathTried = 0, mathBox = 0;
if (process.env.LTXP_E2E_MATH) {
  const cands = lines.flatMap((l, i) => [...l.matchAll(/(q[a-z]+) (\$[^$]+\$) (q[a-z]+)/g)].map((m) => ({ li: i, m })));
  for (const { li, m } of cands.filter((_, k) => k % Math.max(1, Math.floor(cands.length / N_FORWARD)) === 0).slice(0, N_FORWARD)) {
    const col = m.index + m[1].length + 1 + Math.floor(m[2].length / 2);
    mathTried++;
    await sleep(300);
    await page.evaluate(() => document.querySelectorAll(".marker").forEach((x) => x.remove()));
    lua(`vim.api.nvim_win_set_cursor(0, {${li + 1}, ${col}})`);
    const ok = await page.waitForFunction(([prev, next]) => {
      if (document.querySelector(".marker.box")) return "box";
      const mk = document.querySelector(".marker.caret");
      if (!mk) return null;
      // In the page's text order, the caret must lie from the end of `prev` to the start of
      // `next`: on a formula glyph, or at the edge of an adjacent word. (Math glyph positions
      // on screen are irregular, so compare text order, not pixels.)
      const mr = mk.getBoundingClientRect();
      const at = document.caretPositionFromPoint(mr.left + 1, mr.top + mr.height / 2);
      const spans = [...mk.parentElement.querySelectorAll(".textLayer span:not(:has(span))")];
      let text = "", caretAt = -1;
      for (const sp of spans) {
        if (at && sp.firstChild === at.offsetNode) caretAt = text.length + at.offset;
        text += sp.textContent + "\n";
      }
      const pi = text.search(new RegExp(`(?<![A-Za-z])${prev}(?![A-Za-z])`));
      const ni = text.search(new RegExp(`(?<![A-Za-z])${next}(?![A-Za-z])`));
      if (pi < 0 || ni < 0) return "words not on marker page";
      if (caretAt < 0) return "caret not on text";
      return caretAt >= pi + prev.length - 1 && caretAt <= ni + 1 ? "ok" : `caret at text ${caretAt}, outside ${pi + prev.length}..${ni}: "${text.slice(caretAt - 8, caretAt)}|${text.slice(caretAt, caretAt + 8)}"`;
    }, [m[1], m[3]], { timeout: 8000 }).then((h) => h.jsonValue()).catch(() => "no marker");
    if (ok === "ok") mathOk++;
    else if (ok === "box") mathBox++;
    else fail(`math ${m[2]} line ${li + 1}: ${ok}`);
  }
  console.log(`math cursor next to its formula ${mathOk}/${mathTried} (box only ${mathBox})`);
  // click a formula glyph between `prev` and `next`: the editor cursor must land in the
  // source from the end of `prev` to the start of `next`
  let clickOk = 0, clickTried = 0;
  for (const { li, m } of cands.slice(0, N_FORWARD)) {
    const lo = m.index + m[1].length, hi = m.index + m[0].length - m[3].length;
    // move the cursor away first: its reveal scrolls the viewer, which must settle before clicking
    lua(`vim.api.nvim_win_set_cursor(0, {1, 0})`);
    await sleep(800);
    const pick = await page.evaluate(([prev]) => {
      for (const pg of document.querySelectorAll(".page")) {
        for (const sp of pg.querySelectorAll(".textLayer span:not(:has(span))")) {
          const i = sp.textContent.search(new RegExp(`(?<![A-Za-z])${prev}(?![A-Za-z])`));
          if (i < 0) continue;
          sp.scrollIntoView({ block: "center" });
          const r = document.createRange();
          r.setStart(sp.firstChild, i + prev.length - 1);
          r.setEnd(sp.firstChild, i + prev.length);
          const rect = r.getBoundingClientRect();
          // just right of `prev`, past the space: the formula's first glyph
          return { x: rect.right + rect.width * 1.6, y: rect.top + rect.height / 2 };
        }
      }
      return null;
    }, [m[1], m[3]]);
    if (!pick) continue;
    clickTried++;
    await sleep(200);
    await page.mouse.click(pick.x, pick.y);
    const got = await waitFor(() => {
      const [l, col] = lua("vim.api.nvim_win_get_cursor(0)");
      return l !== 1 || col !== 0 ? { line: l - 1, col } : null;
    }, 3000, "cursor jump").catch(() => null);
    if (got && got.line === li && got.col >= lo - 1 && got.col <= hi + 1) clickOk++;
    else fail(`math click ${m[2]} line ${li + 1} -> ${JSON.stringify(got)}, want line ${li} cols ${lo}..${hi}`);
  }
  if (!mathTried || !clickTried) fail(`no formula to test in ${texFile}`);
  console.log(`math click lands in its formula ${clickOk}/${clickTried}`);
}

if (!tried || !fwdTried) fail(`nothing to click or to search in ${texFile}; is it the main file?`);
console.log(`typing latency ${latencyMs} ms; inverse exact ${exact}/${tried} (same line only ${sameLine}); forward exact ${fwdExact}/${fwdTried} (box only ${fwdBox})`);
await browser.close();
keys("<Esc>:qa!<CR>");
await sleep(500);
nvimProc.kill();
process.exit(failures.length ? 1 : 0);
