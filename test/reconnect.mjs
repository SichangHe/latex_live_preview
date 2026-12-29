/** A tab left open across a server restart must display the new PDF on the same port. */
import { spawn } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { chromium } from "playwright-core";
import { BIN, CHROME } from "./bin.mjs";

const browser = await chromium.launch({ executablePath: CHROME });
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ltxp-reconnect-"));
const file = path.join(dir, "main.tex");
const write = (word) => fs.writeFileSync(file, `\\documentclass{article}
\\begin{document}
${"earlierpage\\newpage ".repeat(6)}${word}
\\end{document}
`);
let server;
async function start(port) {
  server = spawn(BIN, [file], {
    env: { ...process.env, LTXP_PORT: port, PATH: `${dir}:${process.env.PATH}` },
    stdio: ["ignore", "ignore", "pipe"],
  });
  let log = "";
  for await (const chunk of server.stderr.iterator({ destroyOnReturn: false })) {
    log += chunk;
    const url = /viewer at (http:\/\/127\.0\.0\.1:\d+\/)/.exec(log)?.[1];
    if (url) {
      server.stderr.resume();
      return url;
    }
  }
  throw new Error(log);
}

try {
  for (const name of ["open", "xdg-open"]) fs.writeFileSync(path.join(dir, name), "#!/bin/sh\n", { mode: 0o755 });
  write("originalword");
  const url = await start("0");
  const page = await browser.newPage({ viewport: { width: 800, height: 800 } });
  const last = page.locator('.page[data-page="7"]');
  const shows = (word) => page.waitForFunction((word) => {
    const span = [...document.querySelectorAll('[data-page="7"] .textLayer span')].find(s => s.textContent.includes(word));
    const r = span?.getBoundingClientRect();
    return r && r.top >= 0 && r.bottom < innerHeight;
  }, word, { timeout: 20000 }).catch(async () => {
    const at = await page.evaluate(() => [document.getElementById("status").textContent, scrollY, document.querySelector('[data-page="7"]')?.getBoundingClientRect().top, document.querySelector('[data-page="7"] .textLayer')?.textContent]);
    throw new Error(`${word} not in view; status, scroll, top and text of page 7: ${JSON.stringify(at)}`);
  });
  await page.goto(url);
  await last.waitFor();
  await page.keyboard.press("=");
  await last.evaluate(el => el.scrollIntoView());
  await shows("originalword");
  write("editedword");
  await shows("editedword");
  const exit = once(server, "exit");
  server.kill("SIGKILL");
  await exit;
  await page.locator("#status").filter({ hasText: "disconnected" }).waitFor();
  // hold the reload while the restarted server gets past the PDFs the old page knows: the old page
  // still runs, and must not use up the saved position
  const reloading = Promise.withResolvers();
  const release = Promise.withResolvers();
  await page.route(url, async (route) => {
    reloading.resolve();
    await release.promise;
    await route.continue();
  });
  write("firstword");
  await start(new URL(url).port);
  await reloading.promise;
  for (const word of ["secondword", "thirdword", "restartedword"]) {
    write(word);
    await new Promise((r) => setTimeout(r, 2000));
  }
  release.resolve();
  await shows("restartedword");
  if ((await last.boundingBox()).width < 800) throw new Error("lost zoom");
  console.log("reconnected on page 7");
} finally {
  if (server && server.exitCode === null && server.signalCode === null) {
    const exit = once(server, "exit");
    server.kill();
    await exit;
  }
  await browser.close();
  fs.rmSync(dir, { recursive: true, force: true });
}
