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
  await page.mouse.click(refBox.x, refBox.y);
  const ok = await page.waitForFunction(() => {
    for (const s of document.querySelectorAll('.page[data-page="3"] .textLayer span')) {
      if (!s.textContent.includes("qzzfartarget")) continue;
      const r = s.getBoundingClientRect();
      return r.top >= 0 && r.bottom <= innerHeight;
    }
    return false;
  }, null, { timeout: 5000 }).then(() => true, () => false);
  if (!ok) {
    const where = await page.evaluate(() => [...document.querySelectorAll(".page")].map((p) => `${p.dataset.page}:${Math.round(p.getBoundingClientRect().top)}:${p.querySelector(".textLayer") ? "drawn" : "blank"}`).join(" "));
    fail(`clicking \\ref did not bring its target into view; pages ${where}, scrollY ${await page.evaluate(() => scrollY)}`);
  }
}
const url = await page.evaluate(() => [...document.querySelectorAll(".linkLayer a")].map((a) => a.href).find((h) => h.startsWith("https://")));
if (url !== "https://example.org/ltxp") fail(`web link href ${url}`);
console.log(failures.length ? `${failures.length} link checks failed` : "ok links");
await browser.close();
fs.rmSync(tmp, { recursive: true, force: true });
process.exit(failures.length ? 1 : 0);
