/** Hyperlinks in the viewer: a \ref link jumps to its target page, hovering it shows a popup
 * of the target, and a \url link opens the URL. Prints only failures and a summary.
 * Usage: node test/links.mjs */
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { chromium } from "playwright-core";

const ROOT = path.resolve(import.meta.dirname, "..");
const CHROME = process.env.LTXP_CHROME ?? path.join(os.homedir(), ".cache/ms-playwright/chromium-1200/chrome-linux64/chrome");
const PORT = 47581;
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "ltxp-links-"));
fs.cpSync(path.join(ROOT, "test/links"), tmp, { recursive: true });
const server = spawn(path.join(ROOT, "target/release/ltxp"), [path.join(tmp, "main.tex")], {
  env: { ...process.env, LTXP_PORT: String(PORT), BROWSER: "true", PATH: `${tmp}:${process.env.PATH}` },
  stdio: ["ignore", "ignore", "ignore"],
});
fs.writeFileSync(path.join(tmp, "xdg-open"), "#!/bin/sh\n");
fs.chmodSync(path.join(tmp, "xdg-open"), 0o755);
process.on("exit", () => server.kill("SIGTERM"));
const failures = [];
const fail = (m) => (failures.push(m), console.log("FAIL", m));
const browser = await chromium.launch({ executablePath: CHROME });
const page = await browser.newPage({ viewport: { width: 900, height: 900 } });
for (let i = 0; i < 60; i++) {
  try {
    await page.goto(`http://127.0.0.1:${PORT}/`);
    break;
  } catch {
    await new Promise((r) => setTimeout(r, 500));
  }
}
await page.waitForFunction(() => document.querySelectorAll(".linkLayer a").length >= 3, null, { timeout: 60000 }).catch(() => fail("no link layer"));
// the \ref to "Far Away" on page 1 points to page 3
const refBox = await page.evaluate(() => {
  const links = [...document.querySelectorAll('.page[data-page="1"] .linkLayer a[href="#"]')];
  const text = (a) => {
    const r = a.getBoundingClientRect();
    return [...a.closest(".page").querySelectorAll(".textLayer span")].filter((s) => {
      const q = s.getBoundingClientRect();
      return q.top < r.bottom && q.bottom > r.top && q.left < r.right && q.right > r.left;
    }).map((s) => s.textContent).join("");
  };
  const a = links.find((l) => text(l).trim().startsWith("3"));
  if (!a) return null;
  const r = a.getBoundingClientRect();
  return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
});
if (!refBox) fail("no \\ref link on page 1");
else {
  await page.mouse.move(refBox.x, refBox.y);
  const pop = await page.waitForFunction(() => document.querySelector(".linkPopup canvas"), null, { timeout: 5000 }).then(() => true, () => false);
  if (!pop) fail("no hover popup");
  // the popup shows the whole target page and scrolls (a table sits above its caption)
  const scrolls = await page.evaluate(() => {
    const p = document.querySelector(".linkPopup");
    return p && p.scrollHeight > p.clientHeight + 50;
  });
  if (!scrolls) fail("popup is not scrollable");
  // moving into the popup keeps it open
  const pr = await page.evaluate(() => {
    const r = document.querySelector(".linkPopup").getBoundingClientRect();
    return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
  });
  await page.mouse.move(pr.x, pr.y, { steps: 5 });
  await page.mouse.wheel(0, -100);
  await new Promise((r) => setTimeout(r, 600));
  if (!(await page.evaluate(() => !!document.querySelector(".linkPopup")))) fail("popup closed when the mouse moved into it");
  await page.mouse.click(refBox.x, refBox.y);
  const ok = await page.waitForFunction(() => {
    for (const s of document.querySelectorAll('.page[data-page="3"] .textLayer span')) {
      if (!s.textContent.includes("qzzfartarget")) continue;
      const r = s.getBoundingClientRect();
      return r.top >= 0 && r.bottom <= innerHeight;
    }
    return false;
  }, null, { timeout: 5000 }).then(() => true, () => false);
  // back returns to where the link was clicked; forward goes to the target again
  if (ok) {
    const visible = (txt) => page.evaluate((t) => [...document.querySelectorAll(".textLayer span")].some((s) => {
      if (!s.textContent.includes(t)) return false;
      const r = s.getBoundingClientRect();
      return r.top >= 0 && r.bottom <= innerHeight;
    }), txt);
    await page.keyboard.press("Alt+ArrowLeft");
    await new Promise((r) => setTimeout(r, 400));
    if (!(await visible("See Section"))) fail("Alt+Left did not go back to the link");
    await page.keyboard.press("Alt+ArrowRight");
    await new Promise((r) => setTimeout(r, 400));
    if (!(await visible("qzzfartarget"))) fail("Alt+Right did not go forward to the target");
  }
  if (!ok) {
    const where = await page.evaluate(() => [...document.querySelectorAll(".page")].map((p) => `${p.dataset.page}:${Math.round(p.getBoundingClientRect().top)}:${p.querySelector(".textLayer") ? "drawn" : "blank"}`).join(" "));
    fail(`clicking \\ref did not bring its target into view; pages ${where}, scrollY ${await page.evaluate(() => scrollY)}`);
  }
}
// hovering the \ref to the table (caption below it) shows the table itself in the popup
await page.evaluate(() => scrollTo(0, 0));
await page.mouse.move(5, 5);
await new Promise((r) => setTimeout(r, 500));
const tabLink = await page.evaluate(() => {
  const pg = document.querySelector('.page[data-page="1"]');
  const spans = [...pg.querySelectorAll(".textLayer span")];
  for (const a of pg.querySelectorAll('.linkLayer a[href="#"]')) {
    const r = a.getBoundingClientRect();
    const before = spans.filter((s) => {
      const q = s.getBoundingClientRect();
      return Math.abs(q.top - r.top) < 6 && q.right <= r.left + 2;
    }).map((s) => s.textContent).join("");
    if (/Table\s*$/.test(before) || /Table\s*$/.test(spans.find((s) => s.textContent.includes("Table"))?.textContent.split("Table")[0] + "Table")) {
      if (/Table\s*$/.test(before)) return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
    }
  }
  // fallback: the link right after the word "Table"
  for (const s of spans) {
    const i = s.textContent.indexOf("Table");
    if (i < 0) continue;
    const rg = document.createRange();
    rg.setStart(s.firstChild, i);
    rg.setEnd(s.firstChild, i + 5);
    const t = rg.getBoundingClientRect();
    const a = [...pg.querySelectorAll('.linkLayer a[href="#"]')].find((l) => {
      const q = l.getBoundingClientRect();
      return Math.abs(q.top + q.height / 2 - (t.top + t.height / 2)) < 6 && q.left >= t.right - 2;
    });
    if (a) {
      const q = a.getBoundingClientRect();
      return { x: q.left + q.width / 2, y: q.top + q.height / 2 };
    }
  }
  return null;
});
if (!tabLink) fail("no \\ref link to the table");
else {
  await page.mouse.move(tabLink.x, tabLink.y);
  await page.waitForFunction(() => document.querySelector(".linkPopup canvas"), null, { timeout: 5000 }).catch(() => fail("no popup for the table link"));
  await new Promise((r) => setTimeout(r, 300));
  const shown = await page.evaluate(() => {
    const pop = document.querySelector(".linkPopup");
    const pg = document.querySelector('.page[data-page="3"]');
    const cell = [...pg.querySelectorAll(".textLayer span")].find((s) => s.textContent.includes("qzztablecell"));
    if (!pop || !cell) return "missing";
    const frac = (cell.getBoundingClientRect().top - pg.getBoundingClientRect().top) / pg.getBoundingClientRect().height;
    const y = frac * pop.scrollHeight;
    return y >= pop.scrollTop && y <= pop.scrollTop + pop.clientHeight ? "ok" : `table at ${Math.round(y)}, popup shows ${Math.round(pop.scrollTop)}..${Math.round(pop.scrollTop + pop.clientHeight)}`;
  });
  if (shown !== "ok") fail(`table not visible in its link's popup: ${shown}`);
}
const url = await page.evaluate(() => [...document.querySelectorAll(".linkLayer a")].map((a) => a.href).find((h) => h.startsWith("https://")));
if (url !== "https://example.org/ltxp") fail(`web link href ${url}`);
console.log(failures.length ? `${failures.length} link checks failed` : "ok links");
await browser.close();
fs.rmSync(tmp, { recursive: true, force: true });
process.exit(failures.length ? 1 : 0);
