/** Regression tests against the real `ltxp` and LuaLaTeX.
 * Usage: node test/regressions.mjs [CASE... | I/N]; `2/4` runs the second of 4 parts. Needs
 * `pdftotext` and `nvim`; `LTXP_BIN` overrides the binary.
 * Prints only failures and one summary line. */
import { execFileSync, spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { BIN } from "./bin.mjs";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
/** Longest wait for anything a test expects. */
const WAIT_MS = Number(process.env.LTXP_TEST_WAIT_MS ?? 40_000);
/** Quiet time after which no compile is taken to be running; more on slow machines. */
const SETTLE_MS = Number(process.env.LTXP_TEST_SETTLE_MS ?? 3000);
/** Longest time for one case, so that one that hangs is named. */
const CASE_MS = 6 * WAIT_MS;
/** Longest time for a server to end when told to. */
const STOP_MS = 20_000;
/** Longest time for one short command, as a blocking call stops the timers above. */
const COMMAND_MS = 60_000;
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

/** A temporary git repository with `files`. */
class Folder {
  constructor(files) {
    this.dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ltxp-reg-")));
    fs.mkdirSync(path.join(this.dir, ".git"));
    for (const [rel, content] of Object.entries(files)) this.write(rel, content);
  }

  path(rel) {
    return path.join(this.dir, rel);
  }

  write(rel, content) {
    fs.mkdirSync(path.dirname(this.path(rel)), { recursive: true });
    fs.writeFileSync(this.path(rel), content);
  }

  stop() {
    fs.rmSync(this.dir, { recursive: true, force: true });
  }
}

/** A browser tab, more or less. */
class Viewer {
  /** Follows the preview at `url`, saving PDFs to `scratch`. */
  constructor(url, scratch) {
    this.url = url;
    this.scratch = scratch;
    this.done = null;
    let buf = "";
    this.sse = http.get(new URL("/events", url), (res) => {
      res.on("data", (c) => {
        buf += c;
        const lines = buf.split("\n");
        buf = lines.pop();
        for (const line of lines.filter((l) => l.startsWith("data: "))) {
          const msg = JSON.parse(line.slice(6));
          if (msg.type === "pdf") this.lastPdf = msg;
          if (msg.type === "pdf" && msg.kind === "done") this.done = msg;
          if (msg.type === "errors") this.errors = msg;
          if (msg.type === "reveal") this.reveal = msg;
        }
      });
    });
    this.sse.on("error", () => {});
  }

  /** Text of the latest complete PDF, or null. */
  async text() {
    if (!this.done) return null;
    const data = await new Promise((resolve, reject) => http.get(new URL(this.done.url, this.url), (res) => {
      const parts = [];
      res.on("data", (d) => parts.push(d)).on("end", () => resolve(res.statusCode === 200 ? Buffer.concat(parts) : null));
    }).on("error", reject));
    if (!data) return null;
    const pdf = this.scratch;
    fs.writeFileSync(pdf, data);
    try {
      return execFileSync("pdftotext", [pdf, "-"], { timeout: COMMAND_MS, stdio: ["ignore", "pipe", "ignore"] }).toString();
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
}

/** A project folder with `files`, and an `ltxp` language server on it (or `ltxp MAIN` if `disk`). */
class Preview {
  static all = [];

  constructor(files, { disk, env = {}, preview } = {}) {
    Preview.all.push(this);
    this.folder = new Folder(files);
    this.dir = this.folder.dir;
    this.docs = new Map();
    this.messages = [];
    this.stderr = "";
    this.id = 0;
    this.server = spawn(BIN, disk ? [this.path(disk)] : [], { env: { ...process.env, ...env } });
    this.server.stderr.on("data", (c) => {
      this.stderr += c;
      const url = /viewer at (\S+)/.exec(this.stderr)?.[1];
      if (url && !this.viewer) this.viewer = new Viewer(url, this.path(".preview.pdf"));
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
      this.send({ id: ++this.id, method: "initialize", params: { capabilities: {}, initializationOptions: { openBrowser: false, preview: preview && this.uri(preview) } } });
      this.send({ method: "initialized", params: {} });
    }
  }

  path(rel) {
    return this.folder.path(rel);
  }

  uri(rel) {
    return pathToFileURL(this.path(rel)).href;
  }

  write(rel, content) {
    this.folder.write(rel, content);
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

  /** Replaces 0-based line `line`, `old` before, as an editor would. */
  editLine(rel, line, old, text) {
    const version = this.docs.get(rel) + 1;
    this.docs.set(rel, version);
    const range = { start: { line, character: 0 }, end: { line, character: old.length } };
    this.send({ method: "textDocument/didChange", params: { textDocument: { uri: this.uri(rel), version }, contentChanges: [{ range, text }] } });
  }

  /** Waits until no compile started or finished for a while, so reruns are over. */
  async settled(quiet_ms = SETTLE_MS) {
    let last = "";
    let since = Date.now();
    await until("a quiet server", () => {
      const now = `${this.stderr.length} ${this.viewer?.done?.gen}`;
      if (now !== last) [last, since] = [now, Date.now()];
      return this.viewer?.done && Date.now() - since > quiet_ms;
    });
  }

  close(rel) {
    this.send({ method: "textDocument/didClose", params: { textDocument: { uri: this.uri(rel) } } });
  }

  async request(method, params) {
    const id = ++this.id;
    this.send({ id, method, params });
    return (await until(method, () => this.messages.find((m) => m.id === id && !m.method))).result;
  }

  async shows(what, ok, ms) {
    await until("the preview server", () => this.viewer);
    return this.viewer.shows(what, ok, ms);
  }

  runDir() {
    const base = path.join(fs.existsSync("/dev/shm") ? "/dev/shm" : os.tmpdir(), `.ltxp-${process.getuid()}`);
    return fs.realpathSync(path.join(base, fs.readdirSync(base).find((d) => d.startsWith(`ltxp-${this.server.pid}-`))));
  }

  async stop() {
    this.viewer?.sse.destroy();
    const exited = new Promise((r) => (this.server.exitCode === null && this.server.signalCode === null ? this.server.once("exit", r) : r()));
    this.server.kill("SIGTERM");
    const stuck = setTimeout(() => {
      n_stuck++;
      console.log(`FAIL a server ignored SIGTERM for ${STOP_MS / 1000} s; its log ends:\n${this.stderr.slice(-2000)}`);
      this.server.kill("SIGKILL");
    }, STOP_MS);
    await exited;
    clearTimeout(stuck);
    this.folder.stop();
  }
}

const CASES = {};
let n_stuck = 0;

/** A viewer connecting after a finished compile must not see a stale partial last. */
CASES.replay = async () => {
  const p = new Preview({ "main.tex": tex("firstpage\\newpage lastpage") });
  p.open("main.tex");
  await p.shows(null, "lastpage");
  await p.settled();
  const tab = new Viewer(p.viewer.url, p.path("tab.pdf"));
  try {
    await until("replayed errors", () => tab.errors);
    if (tab.lastPdf?.kind !== "done") throw new Error(JSON.stringify(tab.lastPdf));
  } finally {
    tab.sse.destroy();
  }
};

function killWithHelpers(server) {
  server.kill("SIGSTOP");
  const pid = server.pid;
  const processes = execFileSync("ps", ["-A", "-o", "pid=,ppid=,args="], { encoding: "utf8" }).split("\n").map((l) => l.trim().split(/\s+/));
  const helpers = processes.filter(([, parent, ...args]) => Number(parent) === pid && args.some((a) => /^ltxp-(guard|cleanup)$/.test(a))).map(([id]) => Number(id));
  if (helpers.length !== 2) throw new Error(`${helpers.length} cleanup helpers`);
  // Both are unreaped children until the server starts shutdown.
  for (const id of helpers) process.kill(id, "SIGKILL");
  server.kill("SIGKILL");
}

/** When no snapshot survived to clean up, the next start collects only the abandoned run. */
CASES.abandonedRun = async () => {
  const live = new Preview({ "main.tex": tex("stillhere") });
  live.open("main.tex");
  await live.shows(null, "stillhere");
  const p = new Preview({ "main.tex": "\\documentclass{nosuchltxpclass}\n" });
  p.open("main.tex");
  await until("failed compile", () => p.viewer?.errors?.noPdf);
  const run = p.runDir();
  killWithHelpers(p.server);
  await until("server exit", () => p.server.signalCode);
  const next = new Preview({ "main.tex": tex("newpaper") });
  next.open("main.tex");
  await next.shows(null, "newpaper");
  if (fs.existsSync(run)) throw new Error("abandoned run survived restart");
  live.change("main.tex", tex("stilleditable"));
  await live.shows(null, "stilleditable");
};

/** TeX may still be starting, before it has opened the server's event FIFO. */
if (process.platform === "linux") CASES.killedDuringStartup = async () => {
  const bin = new Folder({});
  bin.write("lualatex", `#!/bin/sh\necho $$ > '${bin.path("pid")}'\nexec sleep 60\n`);
  fs.chmodSync(bin.path("lualatex"), 0o755);
  const p = new Preview({ "main.tex": tex("alpha") }, { env: { PATH: `${bin.dir}:${process.env.PATH}` } });
  let pid, run;
  try {
    p.open("main.tex");
    pid = Number(await until("TeX startup", () => fs.existsSync(bin.path("pid")) && fs.readFileSync(bin.path("pid"), "utf8").trim()));
    run = p.runDir();
    killWithHelpers(p.server);
    await until("TeX exit", () => !alive(pid), 3000);
  } finally {
    bin.stop();
  }
  const next = new Preview({ "main.tex": tex("restart") });
  next.open("main.tex");
  await next.shows(null, "restart");
  if (fs.existsSync(run)) throw new Error("abandoned startup survived restart");
  const marker = path.join(path.dirname(run), "." + path.basename(run) + ".lock");
  if (fs.existsSync(marker)) throw new Error("orphan run lock " + marker);
};

/** Even SIGKILL must not strand the preview's saved TeX processes. */
async function killPreview(withHelpers) {
  const p = new Preview({ "main.tex": tex("alpha\\newpage bravo\\newpage charlie") });
  p.open("main.tex");
  await p.shows(null, "charlie");
  await p.settled();
  const run = p.runDir();
  const snapshots = fs.readdirSync(run).filter((f) => /^snap-\d+$/.test(f)).map((f) => Number(f.slice(5))).filter(alive);
  if (!snapshots.length) throw new Error("no live snapshots");
  if (withHelpers) killWithHelpers(p.server);
  else p.server.kill("SIGKILL");
  if (withHelpers) {
    await until("snapshots to exit", () => !snapshots.some(alive), 5000);
    const next = new Preview({ "main.tex": tex("restart") });
    next.open("main.tex");
    await next.shows(null, "restart");
  }
  await until("snapshots and run directory to disappear", () => !fs.existsSync(run) && !snapshots.some(alive), 5000);
}

CASES.killedServer = () => killPreview(false);
// macOS does not tell a snapshot that the event FIFO has no reader any more.
if (process.platform === "linux") CASES.killedHelpers = () => killPreview(true);

/** Emacs 29 can kill the server immediately after its shutdown reply. */
CASES.shutdown = async () => {
  const p = new Preview({ "main.tex": tex("alphaword") });
  p.open("main.tex");
  await p.shows(null, "alphaword");
  const run = p.runDir();
  await p.request("shutdown", null);
  if (fs.existsSync(run)) throw new Error("preview files still present after shutdown reply");
};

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

/** Lua that leaves a hidden (unwatched) file in the project, telling a test how far TeX got. */
const mark = (name) => `io.open(os.getenv("LTXP_PROJECT") .. "/.${name}", "w"):close()`;

/** Keeps TeX busy for `s` seconds or more. */
const busyFor = (s) => `\\directlua{local t = os.time() while os.time() - t <= ${s} do end}`;

/** A data file changed while TeX runs reaches the preview. */
CASES.changeDuringRun = async () => {
  const data = `\\directlua{local f = io.open(os.getenv("LTXP_PROJECT") .. "/data.csv") tex.sprint(f:read("l")) f:close() ${mark("read")}}`;
  const doc = `\\documentclass{article}\n\\begin{document}\nalphaword\n\n${data}\n\n${busyFor(3)}\n\\end{document}\n`;
  const p = new Preview({ "main.tex": doc, "data.csv": "olddata\n" });
  p.open("main.tex");
  await p.shows(null, "olddata");
  await p.settled();
  fs.rmSync(p.path(".read"));
  p.editLine("main.tex", 2, "alphaword", "bravoword");
  await until("TeX to read the data", () => fs.existsSync(p.path(".read")));
  p.write("data.csv", "newdata\n");
  await p.shows(null, (t) => t.includes("newdata") && t.includes("bravoword"));
};

/** A file that TeX's own tools rewrite differently on every run compiles ever more rarely. */
CASES.toolOutput = async () => {
  const doc = tex(`alphaword\n\n\\directlua{os.execute("date +" .. string.char(37, 115, 37, 78) .. " > stamp.csv")}\n${busyFor(1)}`);
  const p = new Preview({ "main.tex": doc });
  p.open("main.tex");
  await p.shows(null, "alphaword");
  const n_runs = () => p.stderr.match(/cold start|resume after/g).length;
  await sleep(45_000);
  // the first compile, its rerun, 2 at once, then after 1, 2, 4, 8 and 16 s
  if (n_runs() > 9) throw new Error(`compiles again and again:\n${p.stderr}`);
};

/** Each of many saves made while the one before compiles reaches the preview. */
CASES.savesDuringRuns = async () => {
  const data = `\\directlua{local f = io.open(os.getenv("LTXP_PROJECT") .. "/data.csv") tex.sprint(f:read("l")) f:close() ${mark("read")}}`;
  const p = new Preview({ "main.tex": tex(`${data}\n\n${busyFor(2)}`), "data.csv": "version0\n" });
  p.open("main.tex");
  await p.shows(null, "version0");
  await p.settled(Math.max(6000, SETTLE_MS));
  fs.rmSync(p.path(".read"));
  p.write("data.csv", "version1\n");
  for (let v = 2; v <= 5; v++) {
    await until(`TeX to read version ${v - 1}`, () => fs.existsSync(p.path(".read")));
    fs.rmSync(p.path(".read"));
    p.write("data.csv", `version${v}\n`);
  }
  await p.shows(null, "version5");
};

/** A closed file put back on disk to what it was before it was edited shows as that. */
CASES.revertAfterClose = async () => {
  const p = new Preview({ "main.tex": tex("\\input{chap}"), "chap.tex": "alphaword\n" });
  p.open("main.tex");
  p.open("chap.tex");
  await p.shows(null, "alphaword");
  await p.settled();
  p.editLine("chap.tex", 0, "alphaword", "bravoword");
  p.write("chap.tex", "bravoword\n");
  await p.shows(null, "bravoword");
  await p.settled();
  p.close("chap.tex");
  await sleep(1000);
  p.write("chap.tex", "alphaword\n");
  await p.shows(null, "alphaword");
};

/** A TeX process that dies is reported, and later changes compile again. */
CASES.deadProcess = async () => {
  // kills TeX itself while `die.flag` (unwatched) is in the project
  const die = `\\directlua{local f = io.open(os.getenv("LTXP_PROJECT") .. "/die.flag") if f then os.execute("kill -9 $PPID") end}`;
  const data = `\\directlua{local f = io.open(os.getenv("LTXP_PROJECT") .. "/data.csv") tex.sprint(f:read("l")) f:close()}`;
  const p = new Preview({ "main.tex": tex(`alphaword\n\n${data}\n\n${die}`), "data.csv": "olddata\n", "die.flag": "" });
  const reports = () => p.messages.filter((m) => m.method === "window/showMessage" && m.params.message.includes("stopped unexpectedly")).length;
  p.open("main.tex");
  await until("a report of the dead first compile", () => reports() === 1);
  fs.rmSync(p.path("die.flag"));
  p.write("data.csv", "newdata\n");
  await p.shows(null, "newdata");
  await p.settled();
  p.write("die.flag", "");
  p.editLine("main.tex", 2, "alphaword", "bravoword");
  await until("a report of the dead resumed compile", () => reports() === 2);
  fs.rmSync(p.path("die.flag"));
  p.write("data.csv", "lastdata\n");
  await p.shows(null, "lastdata");
};

/** Why LaTeX cannot start reaches the editor and the preview. */
CASES.cannotStart = async () => {
  const p = new Preview({ "main.tex": tex("alphaword") }, { env: { LC_ALL: "xx_YY.UTF-8" } });
  p.open("main.tex");
  const why = "check the 'locale' settings";
  await until("the reason in the editor", () => p.messages.find((m) => m.method === "window/showMessage" && m.params.message.includes(why)));
  await until("the reason in the preview", () => p.viewer.errors?.messages.some((m) => m.includes(why)));
};

/** Errors in files with long paths reach the editor and the preview. */
CASES.longPathError = async () => {
  const chapter = "a-folder-with-a-rather-long-name/and-a-chapter-with-a-long-name-too.tex";
  const p = new Preview({ "main.tex": tex(`\\input{${chapter}}`), [chapter]: "word \\nosuchcommand\n" });
  p.open("main.tex");
  const found = () => p.messages.find((m) => m.method === "textDocument/publishDiagnostics" && m.params.uri === p.uri(chapter) && m.params.diagnostics.length);
  const { params } = await until("a diagnostic in the chapter", found);
  const [d] = params.diagnostics;
  if (d.range.start.line !== 0 || !d.message.startsWith("Undefined control sequence")) throw new Error(`wrong diagnostic ${JSON.stringify(d)}`);
};

/** Runs `test(p, preview, remote)` against a headless Neovim with the plugin, in a project of
 * `files`; `preview(rel)` runs `:LtxpPreview` there and follows the page that opens. */
async function inNeovim(files, test) {
  const p = new Folder({
    ...files,
    "init.lua": `vim.opt.rtp:prepend(${JSON.stringify(path.join(ROOT, "editors/nvim"))})
vim.cmd("filetype plugin on")
vim.o.hidden = true
vim.ui.open = function(url) vim.g.opened = url return {} end
require("ltxp").setup({ cmd = { ${JSON.stringify(BIN)} } })`,
  });
  const sock = p.path(".nvim.sock");
  const nvim = spawn("nvim", ["--headless", "-n", "--listen", sock, "-u", p.path("init.lua")], { cwd: p.dir, stdio: "ignore" });
  const remote = (expr) => execFileSync("nvim", ["--server", sock, "--remote-expr", expr], { timeout: COMMAND_MS, stdio: ["ignore", "pipe", "pipe"] }).toString().trim();
  const viewers = [];
  const preview = async (rel) => {
    remote(`execute("let g:opened = '' | edit ${p.path(rel)} | LtxpPreview")`);
    const url = await until(`a preview of ${rel}`, () => remote("get(g:, 'opened', '')"));
    viewers.push(new Viewer(url, p.path(".preview.pdf")));
    return viewers.at(-1);
  };
  try {
    await until("Neovim", () => fs.existsSync(sock));
    await test(p, preview, remote);
  } finally {
    for (const v of viewers) v.sse.destroy();
    const exited = new Promise((r) => nvim.once("exit", r));
    nvim.kill("SIGTERM");
    await exited;
    p.stop();
  }
}

/** In Neovim, previewing a second paper of the same repository shows that paper. */
CASES.nvimSecondPaper = () => inNeovim(
  { "a/main.tex": tex("alphaword\\input{sec}"), "a/sec.tex": "sectionword\n", "b/main.tex": tex("bravoword") },
  async (p, preview) => {
    const shows = async (rel, word) => {
      const v = await preview(rel);
      await v.shows(null, word);
      return v.url;
    };
    const a = await shows("a/main.tex", "alphaword");
    const b = await shows("b/main.tex", "bravoword");
    if (a === b) throw new Error("both papers have one preview");
    if ((await shows("a/sec.tex", "sectionword")) !== a) throw new Error("a sub-file of the first paper left its preview");
    if ((await shows("b/main.tex", "bravoword")) !== b) throw new Error("previewing again started another preview");
  },
);

/** With two papers in one folder, a sub-file of the second stays with the second's preview. */
CASES.nvimSharedFolder = () => inNeovim(
  { "a.tex": tex("alphaword"), "b.tex": tex("bravoword\\input{bch}"), "bch.tex": "sectionword\n" },
  async (p, preview, remote) => {
    await (await preview("a.tex")).shows(null, "alphaword");
    const b = await preview("b.tex");
    await b.shows(null, "sectionword");
    const again = await preview("bch.tex");
    if (again.url !== b.url) throw new Error(`the sub-file opened ${again.url}, not ${b.url}`);
    remote("setline(1, 'typedword')");
    remote('execute("doautocmd TextChanged")');
    await b.shows(null, "typedword");
    const n_clients = remote("luaeval('#(vim.lsp.get_clients or vim.lsp.get_active_clients)({ name = \"ltxp\" })')");
    if (n_clients !== "2") throw new Error(`${n_clients} previews for 2 papers`);
  },
);

/** A large file in TeX's output folder is shared by the processes, not copied for each. */
CASES.largeOutputFile = async () => {
  const MIB = 1 << 20;
  const SIZE = 32 * MIB;
  const write = `\\directlua{local f = assert(io.open("big.dat", "w")) f:write(string.rep("x", ${SIZE})) f:close()}`;
  const readBack = `\\directlua{tex.sprint("size" .. lfs.attributes("big.dat", "size"))}`;
  const paragraphs = Array.from({ length: 12 }, (_, i) => `\\directlua{local t = os.clock() while os.clock() - t < 0.07 do end}paragraph ${i}.`);
  const p = new Preview({ "main.tex": tex(`alphaword\n\n${write}\n\n${paragraphs.join("\n\n")}\n\n${readBack}`) });
  p.open("main.tex");
  await p.shows(null, `size${SIZE}`);
  await p.settled();
  // below the write, then above it, so that a resumed process writes the file again
  let last = 2 + 4 + 2 * (paragraphs.length - 1);
  p.editLine("main.tex", last, paragraphs.at(-1), "changedword.");
  await p.shows(null, (t) => t.includes("changedword") && t.includes(`size${SIZE}`));
  await p.settled();
  p.editLine("main.tex", 2, "alphaword", "bravoword");
  await p.shows(null, (t) => t.includes("bravoword") && t.includes(`size${SIZE}`));
  await p.settled();
  const run = p.runDir();
  const inodes = new Map();
  for (const entry of fs.readdirSync(run, { recursive: true })) {
    const stat = fs.lstatSync(path.join(run, entry), { throwIfNoEntry: false });
    if (stat?.isFile()) inodes.set(stat.ino, stat.size);
  }
  const disk = [...inodes.values()].reduce((a, b) => a + b, 0);
  // the shared copy, and one for each run that wrote the file itself
  if (disk > 4 * SIZE) throw new Error(`the run dir holds ${disk / MIB} MiB`);
  if (!fs.existsSync("/proc/self/smaps_rollup")) return;
  let memory = 0;
  let n_processes = 0;
  for (const pid of fs.readdirSync("/proc").filter((d) => /^\d+$/.test(d))) {
    try {
      if (!fs.readFileSync(`/proc/${pid}/environ`, "utf8").includes(`LTXP_RUN=${run}\0`)) continue;
      memory += Number(/^Pss:\s+(\d+)/m.exec(fs.readFileSync(`/proc/${pid}/smaps_rollup`, "utf8"))?.[1] ?? 0) * 1024;
      n_processes++;
    } catch {}
  }
  if (n_processes < 8 || memory > 12 * SIZE) throw new Error(`${n_processes} processes take ${memory / MIB} MiB`);
};

/** A large file of the output folder can be rewritten with `io.output` in a resumed run. */
CASES.largeOutputRewritten = async () => {
  const MIB = 1 << 20;
  const write = (open, size) => `\\directlua{local f = assert(${open}) f:write(string.rep("x", ${size})) f:close()}`;
  const readBack = `\\directlua{tex.sprint("size" .. lfs.attributes("big.dat", "size"))}`;
  const paragraphs = Array.from({ length: 12 }, (_, i) => `\\directlua{local t = os.clock() while os.clock() - t < 0.07 do end}paragraph ${i}.`);
  const p = new Preview({ "main.tex": tex(`${write('io.open("big.dat", "w")', 5 * MIB)}\n\n${paragraphs.join("\n\n")}\n\n\\directlua{if not pcall(io.output, "big.dat") then ${mark("denied")} end}${write('io.open("big.dat", "w")', 6 * MIB)}${readBack}`) });
  p.open("main.tex");
  await p.shows(null, `size${6 * MIB}`);
  await p.settled();
  p.editLine("main.tex", 2 + 2 + 2 * (paragraphs.length - 1), paragraphs.at(-1), "changedword.");
  await p.shows(null, (t) => t.includes("changedword") && t.includes(`size${6 * MIB}`));
  if (fs.existsSync(p.path(".denied"))) throw new Error("io.output could not open the file");
};

/** `\\include`d chapters in sub-folders compile, with their references and citations. */
CASES.includeSubfolder = async () => {
  const main = tex("See section~\\ref{sec:two}.\n\\include{chapters/one}\n\\include{chapters/deep/two}\n\\bibliographystyle{plain}\n\\bibliography{refs}");
  const p = new Preview({
    "main.tex": main,
    "chapters/one.tex": "\\section{One}\nalphaword \\cite{knuth}.\n",
    // slow enough for a snapshot between the paragraphs, with the chapter's `.aux` open
    "chapters/deep/two.tex": "\\section{Two}\\label{sec:two}\n\\directlua{local t = os.clock() while os.clock() - t < 0.1 do end}echoword\n\ncharlieword\n",
    "refs.bib": "@book{knuth, author={Donald Knuth}, title={Citedtitle}, year={1984}, publisher={AW}}\n",
  });
  p.open("main.tex");
  const complete = (word) => (t) => t.includes(word) && t.includes("See section 2.") && t.includes("[1]") && t.includes("Citedtitle");
  await p.shows("the chapters, reference and citation", complete("charlieword"));
  p.open("chapters/deep/two.tex");
  await p.settled();
  p.editLine("chapters/deep/two.tex", 3, "charlieword", "deltaword");
  await p.shows("the edit, reference and citation", complete("deltaword"));
};

/** Saved boxes and embedded figures are not pages: an edit must not claim that only pages after
 * the edited one changed, or the viewer keeps showing the old page. */
CASES.boxesAreNotPages = async () => {
  const boxes = "\\setbox0\\hbox{box}\\saveboxresource0 \\useboxresource\\lastsavedboxresourceindex ".repeat(3);
  const p = new Preview({ "main.tex": tex(`${boxes}first\\newpage\nalphaword\\newpage\nthird`) });
  p.open("main.tex");
  await p.shows(null, "alphaword");
  await p.settled();
  p.editLine("main.tex", 3, "alphaword\\newpage", "bravoword\\newpage");
  await p.shows(null, "bravoword");
  const { firstChanged } = p.viewer.done;
  if (firstChanged !== 2) throw new Error(`the edit on page 2 was announced as page ${firstChanged}`);
};

/** An incremental compile keeps the bibliography and table of contents, without a full one. */
CASES.incrementalKeepsAux = async () => {
  const body = "Abstract alphaword \\cite{knuth}.\n\n\\tableofcontents\n\\section{Headingword}\nText.\n\\bibliographystyle{plain}\n\\bibliography{refs}";
  const p = new Preview({ "main.tex": tex(body), "refs.bib": "@book{knuth, author={Donald Knuth}, title={Citedtitle}, year={1984}, publisher={AW}}\n" });
  p.open("main.tex");
  const complete = (t) => t.includes("Citedtitle") && t.includes("Contents") && t.split("Headingword").length === 3;
  await p.shows("the bibliography and contents", complete);
  await p.settled();
  const n_cold = () => p.stderr.match(/cold start/g).length;
  const before = n_cold();
  p.editLine("main.tex", 2, "Abstract alphaword \\cite{knuth}.", "Abstract bravoword \\cite{knuth}.");
  await p.shows(null, "bravoword");
  await p.settled();
  const text = await p.viewer.text();
  if (!complete(text)) throw new Error(`incomplete after the edit:\n${text}`);
  if (n_cold() !== before) throw new Error(`the edit caused a full compile:\n${p.stderr}`);
};

/** A click after a final accented letter still moves the editor. */
CASES.clickAfterAccent = async () => {
  const line = "Several plain words, then the last ones end in café";
  const p = new Preview({ "main.tex": tex(line) });
  p.open("main.tex");
  await p.shows(null, "café");
  await p.settled();
  const click = { url: p.viewer.done.url, page: 1, x: 200, y: 130, before: "wordsthenthelastonesendincafe", after: "" };
  await new Promise((r) => http.request(new URL("/click", p.viewer.url), { method: "POST" }, (res) => res.resume().on("end", r)).end(JSON.stringify(click)));
  const jump = await until("the editor to jump", () => p.messages.find((m) => m.method === "window/showDocument" && m.params.selection));
  const { line: l, character } = jump.params.selection.start;
  if (l !== 2 || character !== line.length) throw new Error(`jumped to ${l}:${character}`);
};

/** A click on a short text next to an `\\input` goes to the word clicked, not into the other file. */
CASES.clickShortText = async () => {
  for (const gap of ["", "\n"]) {
    const p = new Preview({
      "main.tex": tex(`Main words.\n${gap}\\input{sections/intro}`),
      "sections/intro.tex": "\\section{Introword}\nSubfile text.\n\nInline $x+y=z$ tail.\n",
    });
    p.open("main.tex");
    await p.shows(null, "Subfile");
    await p.settled();
    const rest = "1introwordsubfiletextinlinexyztail1";
    for (const [x, before, after, want] of [
      [155, "", `mainwords${rest}`, 0],
      [180, "main", `words${rest}`, 5],
      [180, "mainwo", `rds${rest}`, 7],
    ]) {
      p.messages.length = 0;
      const click = { url: p.viewer.done.url, page: 1, x, y: 131, before, after };
      await new Promise((r) => http.request(new URL("/click", p.viewer.url), { method: "POST" }, (res) => res.resume().on("end", r)).end(JSON.stringify(click)));
      const { params } = await until("the editor to jump", () => p.messages.find((m) => m.method === "window/showDocument" && m.params.selection));
      const { line, character } = params.selection.start;
      if (!params.uri.endsWith("/main.tex") || line !== 2 || character !== want) throw new Error(`${before}|: jumped to ${params.uri}:${line}:${character}`);
    }
  }
};

/** A click on a word that LaTeX printed does not go to the same word elsewhere. */
CASES.clickPrintedLabel = async () => {
  const p = new Preview({ "main.tex": tex("The next theorem is our main tool in the argument below.\n\\begin{theorem}\nEvery bounded monotone sequence converges to a limit.\n\\end{theorem}", "\\newtheorem{theorem}{Theorem}\n") });
  p.open("main.tex");
  await p.shows(null, "monotone");
  await p.settled();
  const click = { url: p.viewer.done.url, page: 1, x: 150, y: 150, before: "thenexttheoremisourmaintoolintheargumentbelowthe", after: "orem1everyboundedmonotonesequenceconvergestoalimit1" };
  await new Promise((r) => http.request(new URL("/click", p.viewer.url), { method: "POST" }, (res) => res.resume().on("end", r)).end(JSON.stringify(click)));
  const { params } = await until("the editor to jump", () => p.messages.find((m) => m.method === "window/showDocument" && m.params.selection));
  const { line, character } = params.selection.start;
  if (line === 3 && character < 50) throw new Error(`jumped to ${line}:${character}`);
};

/** An unknown command is named, also when it comes from a macro. */
CASES.namesUnknownCommand = async () => {
  const p = new Preview({ "main.tex": tex("Some text \\nosuchmacro and more. \\foo", "\\newcommand\\foo{x \\alsomissing y}\n") });
  p.open("main.tex");
  await p.shows(null, "Some text");
  const { messages } = await until("errors", () => p.viewer.errors?.messages.length === 2 && p.viewer.errors);
  for (const [i, name] of ["nosuchmacro", "alsomissing"].entries()) {
    if (!messages[i].endsWith(`Undefined control sequence: \\${name}`)) throw new Error(JSON.stringify(messages));
  }
};

/** `ltxp uninstall` takes the lines for people without a plugin manager out of `init.lua`. */
CASES.uninstallNvimLines = async () => {
  const lines = 'vim.opt.rtp:append(vim.fn.expand("~/.local/share/ltxp/nvim"))\nrequire("ltxp").setup({ cmd = { vim.fn.expand("~/.local/bin/ltxp") } })\n';
  const home = new Folder({ ".config/nvim/init.lua": `vim.o.number = true\n${lines}vim.o.wrap = false\nrequire("ltxp").setup({}); other()\n` });
  try {
    const bin = home.path(".local/bin/ltxp");
    fs.mkdirSync(path.dirname(bin), { recursive: true });
    fs.copyFileSync(BIN, bin);
    // no PATH, so that it cannot find the real VS Code
    const r = spawnSync(bin, ["uninstall", "--yes"], { env: { HOME: home.dir }, timeout: COMMAND_MS, encoding: "utf8" });
    const left = fs.readFileSync(home.path(".config/nvim/init.lua"), "utf8");
    if (r.status !== 0 || left !== "vim.o.number = true\nvim.o.wrap = false\nrequire(\"ltxp\").setup({}); other()\n" || !r.stdout.includes("init.lua:3: require")) throw new Error(`${r.stdout}${r.stderr}${left}`);
  } finally {
    home.stop();
  }
};

/** A clone that cannot get its own output files does not write into its snapshot's. */
CASES.detachFailure = async () => {
  const p = new Preview({ "main.tex": tex("alphaword") });
  p.open("main.tex");
  await p.shows(null, "alphaword");
  await p.settled();
  const [, generation] = /out\/g(\d+)\//.exec(p.viewer.done.url);
  const run = p.runDir();
  // a folder where the next clone wants its log file, standing in for a full disk
  fs.mkdirSync(path.join(run, `g${Number(generation) + 1}`, "main.log"), { recursive: true });
  const log = path.join(run, `g${generation}`, "main.log");
  // held open, as the run dir it is in may be cleaned up meanwhile
  const fd = fs.openSync(log, "r");
  const contents = () => {
    const bytes = Buffer.alloc(fs.fstatSync(fd).size);
    fs.readSync(fd, bytes, 0, bytes.length, 0);
    return bytes.toString("latin1");
  };
  const before = contents();
  p.editLine("main.tex", 2, "alphaword", "bravoword");
  await p.shows(null, "bravoword");
  const after = contents();
  fs.closeSync(fd);
  if (after !== before) throw new Error("the failed clone wrote into an earlier log");
};

/** A new file under a symlinked folder keeps following the editor once saved. */
CASES.newFileThroughSymlink = async () => {
  const p = new Preview({ "main.tex": tex("mainword"), "real/.keep": "" });
  fs.symlinkSync("real", p.path("link"));
  p.open("main.tex");
  await p.shows(null, "mainword");
  await p.settled();
  p.open("link/new.tex", "");
  p.change("link/new.tex", "alphaword\n");
  p.write("link/new.tex", "alphaword\n");
  p.editLine("main.tex", 2, "mainword", "mainword \\input{link/new}");
  await p.shows(null, "alphaword");
  p.change("link/new.tex", "bravoword\n");
  await p.shows(null, "bravoword");
};

/** Inputs deeper than the folders the watcher scans are still followed. */
CASES.deepInput = async () => {
  const chapter = "a/b/c/d/e/f/chap.tex";
  const p = new Preview({ "main.tex": tex(`\\input{${chapter}}`), [chapter]: "alphaword\n" }, { disk: "main.tex" });
  await p.shows(null, "alphaword");
  await p.settled();
  p.write(chapter, "bravoword\n");
  await p.shows(null, "bravoword");
};

/** Deleting an input shows in the preview. */
CASES.deletedInput = async () => {
  const p = new Preview({ "main.tex": tex("\\IfFileExists{chap.tex}{\\input{chap}}{gonemarker}"), "chap.tex": "alphaword\n" }, { disk: "main.tex" });
  await p.shows(null, "alphaword");
  await p.settled();
  fs.rmSync(p.path("chap.tex"));
  await p.shows(null, "gonemarker");
};

/** A taken viewer port is reported in the editor. */
CASES.portInUse = async () => {
  const taken = net.createServer().listen(0, "127.0.0.1");
  await new Promise((r) => taken.once("listening", r));
  try {
    const p = new Preview({ "main.tex": tex("alphaword") }, { env: { LTXP_PORT: String(taken.address().port) } });
    p.open("main.tex");
    await until("a message about the port", () => p.messages.find((m) => m.method === "window/showMessage" && m.params.message.includes("port")));
  } finally {
    taken.close();
  }
};

const bibEntry = (title) => `@book{knuth, author={Donald Knuth}, title={${title}}, year={1984}, publisher={AW}}\n`;
const cited = "Abstract alphaword \\cite{knuth}.\n\\bibliographystyle{plain}\n\\bibliography{refs}";

/** A file written during the compile that bibtex follows does not cost the citations. */
CASES.changeBeforeBibtex = async () => {
  const p = new Preview({ "main.tex": tex(`\\directlua{${mark("started")}}\n${busyFor(2)}\n${cited}`), "refs.bib": bibEntry("Citedtitle") });
  p.open("main.tex");
  await until("TeX to start", () => fs.existsSync(p.path(".started")));
  p.write("other.png", "not read by TeX");
  await p.shows("the citation", (t) => t.includes("Citedtitle") && t.includes("[1]"));
};

/** A `.bib` change still arrives when the user types while bibtex runs on it. */
CASES.editDuringBibtex = async () => {
  const real = process.env.PATH.split(path.delimiter).map((d) => path.join(d, "bibtex")).find((f) => fs.existsSync(f));
  // the real bibtex, slowed so that the edit surely happens while it runs
  const slow = new Folder({});
  fs.writeFileSync(slow.path("bibtex"), `#!/bin/sh\ntouch '${slow.path("started")}'\nsleep 3\nexec '${real}' "$@"\n`, { mode: 0o755 });
  try {
    const p = new Preview({ "main.tex": tex(cited), "refs.bib": bibEntry("Oldtitle") }, { env: { PATH: `${slow.dir}${path.delimiter}${process.env.PATH}` } });
    p.open("main.tex");
    await p.shows(null, "Oldtitle");
    await p.settled(Math.max(6000, SETTLE_MS));
    fs.rmSync(slow.path("started"));
    p.write("refs.bib", bibEntry("Newtitle"));
    await until("bibtex to start", () => fs.existsSync(slow.path("started")));
    p.editLine("main.tex", 2, "Abstract alphaword \\cite{knuth}.", "Abstract bravoword \\cite{knuth}.");
    await p.shows("the new title and text", (t) => t.includes("Newtitle") && t.includes("bravoword"));
  } finally {
    slow.stop();
  }
};

/** Stopping a preview while BibTeX runs must not leave it behind. */
CASES.shutdownBibtex = async () => {
  const bin = new Folder({});
  bin.write("bibtex", `#!/bin/sh\necho $$ > '${bin.path("pid")}'\nexec sleep 60\n`);
  fs.chmodSync(bin.path("bibtex"), 0o755);
  let pid;
  try {
    const p = new Preview({ "main.tex": tex(cited), "refs.bib": bibEntry("Oldtitle") }, { env: { PATH: `${bin.dir}${path.delimiter}${process.env.PATH}` } });
    p.open("main.tex");
    pid = Number(await until("bibtex", () => fs.existsSync(bin.path("pid")) && fs.readFileSync(bin.path("pid"), "utf8").trim()));
    await p.request("shutdown", null);
    if (alive(pid)) throw new Error("BibTeX still running after shutdown");
  } finally {
    bin.stop();
  }
};

/** A bibtex that never exits is killed, and what waited for it still arrives. */
CASES.hungBibtex = async () => {
  const real = process.env.PATH.split(path.delimiter).map((d) => path.join(d, "bibtex")).find((f) => fs.existsSync(f));
  // hangs the first time only
  const hung = new Folder({});
  fs.writeFileSync(hung.path("bibtex"), `#!/bin/sh\nif [ ! -e '${hung.path("pid")}' ]; then echo $$ > '${hung.path("pid")}'; exec sleep 600; fi\nexec '${real}' "$@"\n`, { mode: 0o755 });
  let pid;
  try {
    const p = new Preview({ "main.tex": tex(cited), "refs.bib": bibEntry("Oldtitle") }, { env: { PATH: `${hung.dir}${path.delimiter}${process.env.PATH}` } });
    p.open("main.tex");
    pid = Number(await until("bibtex to start", () => fs.existsSync(hung.path("pid")) && fs.readFileSync(hung.path("pid"), "utf8").trim()));
    p.write("refs.bib", bibEntry("Newtitle"));
    await p.shows("the new title", (t) => t.includes("Newtitle"), 120_000 + WAIT_MS);
    await until("the hung bibtex to be gone", () => !alive(pid));
  } finally {
    hung.stop();
  }
};

function alive(pid) {
  try {
    return process.kill(pid, 0);
  } catch {
    return false;
  }
}

/** `ltxp FILE` previews the paper that FILE belongs to, like the editors. */
CASES.commandLineMain = async () => {
  const files = { "main.tex": tex("mainword\n\n\\input{sections/intro}"), "sections/intro.tex": "\\section{alphaword}\n" };
  const part = new Preview(files, { disk: "sections/intro.tex" });
  await part.shows("the whole paper", (t) => t.includes("mainword") && t.includes("alphaword"));
  part.write("sections/intro.tex", "\\section{bravoword}\n");
  await part.shows(null, "bravoword");
  const named = new Preview({ ...files, "a/b.tex": "% !TEX root = ../main.tex\nunused\n" }, { disk: "a/b.tex" });
  await named.shows("the named main file", "mainword");
  // its class comes from a file it reads, and another paper mentions its name
  const own = new Preview({
    "main.tex": "\\input pre\n\\begin{document}\nownword\n\\end{document}\n",
    "pre.tex": "\\documentclass{article}\n",
    "other.tex": tex("the main result"),
  }, { disk: "main.tex" });
  await own.shows(null, "ownword");
};

/** The editor names the paper to preview, though it opens a file of another paper first, and
 * learns when a file is of another paper than the one shown. */
CASES.namedPaper = async () => {
  const files = { "a.tex": tex("alphaword"), "b.tex": tex("bravoword") };
  const p = new Preview(files, { preview: "b.tex" });
  p.open("a.tex");
  p.open("b.tex");
  await p.shows(null, "bravoword");
  const ask = (rel) => p.request("workspace/executeCommand", { command: "ltxp.previewUrl", arguments: [p.uri(rel)] });
  const other = await ask("a.tex");
  if (!other.otherMain?.endsWith("/a.tex") || !other.main?.endsWith("/b.tex")) throw new Error(JSON.stringify(other));
  if (!(await ask("b.tex")).url) throw new Error("no URL for the paper shown");
};

/** After the end of a text, the mark belongs to that text, not to the next paragraph. */
CASES.cursorAtEnd = async () => {
  const lines = ["Alphaword bravoword charlieword.", "", "Deltaword $x$.", "", "Echoword~\\cite{key}.", "", "Foxtrotword next"];
  const p = new Preview({ "main.tex": tex(lines.join("\n")) });
  p.open("main.tex");
  await p.shows(null, "Foxtrotword");
  const first = p.read("main.tex").split("\n").indexOf(lines[0]);
  const end = async (line, character) => {
    p.viewer.reveal = null;
    p.send({ method: "ltxp/cursor", params: { textDocument: { uri: p.uri("main.tex") }, position: { line: first + line, character } } });
    return (await until("a mark", () => p.viewer.reveal)).end;
  };
  for (const [line, character, want] of [
    [0, lines[0].length, "."],
    [0, "Alphaword".length, ""],
    [0, "Alpha".length, null],
    [0, "Alphaword ".length, null],
    [2, lines[2].length, "."],
    [4, lines[4].length, ""],
    [6, 0, null],
  ]) {
    const got = await end(line, character);
    if (got !== want) throw new Error(`${line}:${character}: ${JSON.stringify(got)}, not ${JSON.stringify(want)}`);
  }
};

/** What cannot be previewed ends `ltxp FILE` with an error status and a reason. */
CASES.commandLineErrors = async () => {
  const folder = new Folder({ "main.tex": tex("alphaword"), "lost.tex": "% !TEX root = gone.tex\n" });
  const taken = net.createServer();
  await new Promise((r) => taken.listen(0, "127.0.0.1", r));
  try {
    for (const [file, why, env] of [
      ["nope.tex", "no such file: nope.tex", {}],
      [".git", "no such file: .git", {}],
      ["lost.tex", "gone.tex, the main file that lost.tex names", {}],
      ["main.tex", "cannot listen on port", { LTXP_PORT: String(taken.address().port) }],
    ]) {
      const r = spawnSync(BIN, [file], { cwd: folder.dir, env: { ...process.env, ...env }, timeout: 10_000, encoding: "utf8" });
      if (r.status !== 1 || !r.stderr.includes(why)) throw new Error(`ltxp ${file}: status ${r.status}, ${r.stderr}`);
    }
  } finally {
    taken.close();
    folder.stop();
  }
};

for (const tool of ["pdftotext", "nvim"]) {
  if (spawnSync(tool, ["-v"]).error) {
    console.log(`cannot run the tests: ${tool} not found`);
    process.exit(1);
  }
}
const part = /^(\d+)\/(\d+)$/.exec(process.argv[2] ?? "1/1");
const names = part ? Object.keys(CASES).filter((_, i) => i % Number(part[2]) === Number(part[1]) - 1) : process.argv.slice(2);
if (!names.length) throw new Error(`no cases in part ${process.argv[2]}`);
let n_failed = 0;
for (const name of names) {
  let limit;
  try {
    await Promise.race([
      CASES[name](),
      new Promise((_, fail) => { limit = setTimeout(() => fail(new Error(`still running after ${CASE_MS / 1000} s`)), CASE_MS); }),
    ]);
  } catch (e) {
    n_failed++;
    console.log(`FAIL ${name}: ${e.message}`);
    if (process.env.LTXP_TEST_LOG) for (const p of Preview.all) console.log(p.stderr.slice(-4000));
  } finally {
    clearTimeout(limit);
  }
  for (const p of Preview.all.splice(0)) await p.stop();
}
console.log(`${names.length - n_failed}/${names.length} passed`);
process.exit(n_failed || n_stuck ? 1 : 0);
