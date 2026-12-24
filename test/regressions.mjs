/** Regression tests against the real `ltxp` and LuaLaTeX.
 * Usage: node test/regressions.mjs [CASE...]; needs `pdftotext`; `LTXP_BIN` overrides the binary.
 * Prints only failures and one summary line. */
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const BIN = process.env.LTXP_BIN ?? path.join(ROOT, "target/release/ltxp");
/** Longest wait for anything a test expects. */
const WAIT_MS = 40_000;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function until(what, get, ms = WAIT_MS) {
  const t0 = Date.now();
  for (;;) {
    const v = await get();
    if (v) return v;
    if (Date.now() - t0 > ms) throw new Error(`timed out waiting for ${what}`);
    await sleep(100);
  }
}

const tex = (body, preamble = "") => `\\documentclass{article}\n${preamble}\\begin{document}\n${body}\n\\end{document}\n`;

/** A project folder with `files`, and an `ltxp` language server on it (or `ltxp MAIN` if `disk`). */
class Preview {
  static all = [];

  constructor(files, { disk, env = {} } = {}) {
    Preview.all.push(this);
    this.dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ltxp-reg-")));
    fs.mkdirSync(path.join(this.dir, ".git"));
    for (const [rel, content] of Object.entries(files)) this.write(rel, content);
    this.docs = new Map();
    this.messages = [];
    this.done = null;
    this.stderr = "";
    this.id = 0;
    this.server = spawn(BIN, disk ? [this.path(disk)] : [], { env: { ...process.env, ...env } });
    this.server.stderr.on("data", (c) => {
      this.stderr += c;
      const url = /viewer at (\S+)/.exec(this.stderr)?.[1];
      if (url && !this.url) this.listen(url);
    });
    let buf = Buffer.alloc(0);
    this.server.stdout.on("data", (c) => {
      if (disk) return;
      buf = Buffer.concat([buf, c]);
      for (;;) {
        const sep = buf.indexOf("\r\n\r\n");
        if (sep < 0) return;
        const len = Number(/Content-Length: (\d+)/.exec(buf.subarray(0, sep))[1]);
        if (buf.length < sep + 4 + len) return;
        const msg = JSON.parse(buf.subarray(sep + 4, sep + 4 + len));
        buf = buf.subarray(sep + 4 + len);
        this.messages.push(msg);
        if (msg.id !== undefined && msg.method) this.send({ id: msg.id, result: { success: true } });
      }
    });
    if (!disk) {
      this.send({ id: ++this.id, method: "initialize", params: { capabilities: {}, initializationOptions: { openBrowser: false } } });
      this.send({ method: "initialized", params: {} });
    }
  }

  listen(url) {
    this.url = url;
    let buf = "";
    this.sse = http.get(new URL("/events", url), (res) => {
      res.on("data", (c) => {
        buf += c;
        const lines = buf.split("\n");
        buf = lines.pop();
        for (const line of lines.filter((l) => l.startsWith("data: "))) {
          const msg = JSON.parse(line.slice(6));
          if (msg.type === "pdf" && msg.kind === "done") this.done = msg;
          if (msg.type === "errors") this.errors = msg;
        }
      });
    });
    this.sse.on("error", () => {});
  }

  path(rel) {
    return path.join(this.dir, rel);
  }

  uri(rel) {
    return pathToFileURL(this.path(rel)).href;
  }

  write(rel, content) {
    fs.mkdirSync(path.dirname(this.path(rel)), { recursive: true });
    fs.writeFileSync(this.path(rel), content);
  }

  read(rel) {
    return fs.readFileSync(this.path(rel), "utf8");
  }

  send(msg) {
    const body = Buffer.from(JSON.stringify({ jsonrpc: "2.0", ...msg }));
    this.server.stdin.write(`Content-Length: ${body.length}\r\n\r\n`);
    this.server.stdin.write(body);
  }

  open(rel, text = this.read(rel)) {
    this.docs.set(rel, 1);
    this.send({ method: "textDocument/didOpen", params: { textDocument: { uri: this.uri(rel), languageId: "latex", version: 1, text } } });
  }

  change(rel, text) {
    const version = this.docs.get(rel) + 1;
    this.docs.set(rel, version);
    this.send({ method: "textDocument/didChange", params: { textDocument: { uri: this.uri(rel), version }, contentChanges: [{ text }] } });
  }

  close(rel) {
    this.send({ method: "textDocument/didClose", params: { textDocument: { uri: this.uri(rel) } } });
  }

  async request(method, params) {
    const id = ++this.id;
    this.send({ id, method, params });
    return (await until(method, () => this.messages.find((m) => m.id === id && !m.method))).result;
  }

  /** Text of the latest complete PDF, or null. */
  async text() {
    if (!this.done) return null;
    const data = await new Promise((resolve, reject) => http.get(new URL(this.done.url, this.url), (res) => {
      const parts = [];
      res.on("data", (d) => parts.push(d)).on("end", () => resolve(res.statusCode === 200 ? Buffer.concat(parts) : null));
    }).on("error", reject));
    if (!data) return null;
    const pdf = this.path(".preview.pdf");
    fs.writeFileSync(pdf, data);
    try {
      return execFileSync("pdftotext", [pdf, "-"], { stdio: ["ignore", "pipe", "ignore"] }).toString();
    } catch {
      return null;
    }
  }

  /** Waits for a complete PDF whose text satisfies `ok`. */
  shows(what, ok, ms) {
    const want = typeof ok === "string" ? (t) => t.includes(ok) : ok;
    return until(`a PDF with ${what ?? ok}`, async () => {
      const t = await this.text();
      return t !== null && want(t) && t;
    }, ms);
  }

  async stop() {
    this.sse?.destroy();
    const exited = new Promise((r) => (this.server.exitCode === null && this.server.signalCode === null ? this.server.once("exit", r) : r()));
    this.server.kill("SIGTERM");
    await exited;
    fs.rmSync(this.dir, { recursive: true, force: true });
  }
}

const CASES = {};

/** Sub-files reached through `..` or a symlink follow the editor buffer. */
CASES.sibling = async () => {
  const p = new Preview({
    "paper/main.tex": tex("\\input{../sections/intro}\n\n\\input{linked}"),
    "sections/intro.tex": "alphaword\n",
    "shared/real.tex": "charlieword\n",
  });
  fs.symlinkSync("../shared/real.tex", p.path("paper/linked.tex"));
  p.open("sections/intro.tex");
  await p.shows("alphaword", "alphaword");
  p.change("sections/intro.tex", "bravoword\n");
  await p.shows(null, "bravoword");
  p.open("paper/linked.tex");
  p.change("paper/linked.tex", "deltaword\n");
  await p.shows(null, "deltaword");
};

const names = process.argv.length > 2 ? process.argv.slice(2) : Object.keys(CASES);
let n_failed = 0;
for (const name of names) {
  try {
    await CASES[name]();
  } catch (e) {
    n_failed++;
    console.log(`FAIL ${name}: ${e.message}`);
    if (process.env.LTXP_TEST_LOG) for (const p of Preview.all) console.log(p.stderr.slice(-4000));
  }
  for (const p of Preview.all.splice(0)) await p.stop();
}
console.log(`${names.length - n_failed}/${names.length} passed`);
process.exit(n_failed ? 1 : 0);
