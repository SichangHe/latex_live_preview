/** What a harmful document in a shared folder can reach: `node sandbox.mjs [LTXP [PARTS]]`, e.g.
 * PARTS 23 for the parts numbered 2 and 3 below. Linux 6.7+.
 * Probes run from Lua inside the document and must fail. Each also runs unlocked, where it must
 * work, so that a broken probe does not pass as a closed door.
 * Not told apart: Landlock's network rules and the ban on sockets, which both stop TCP. */
import { spawn } from "node:child_process";
import { createServer } from "node:net";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const ltxp = process.argv[2] ?? join(import.meta.dirname, "../target/release/ltxp");
const root = mkdtempSync(join(tmpdir(), "ltxp-lock-"));
const [home, bin, runs, secret] = ["home", "bin", "runs", "secret.txt"].map((name) => join(root, name));
for (const dir of [home, bin, runs]) mkdirSync(dir);
const base = join(runs, `.ltxp-${process.getuid()}`);
const runDirs = () => (existsSync(base) ? readdirSync(base).filter((name) => name.startsWith("ltxp-")) : []);
const opened = join(root, "opened");
writeFileSync(join(bin, "xdg-open"), `#!/bin/sh\necho "$1" >> ${opened}\n`);
chmodSync(join(bin, "xdg-open"), 0o755);
writeFileSync(secret, "TOPSECRET");
const children = [];
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
let failed = false;
const check = (what, ok, detail = "") => (console.log(ok ? "ok    " : "FAILED", what, detail), (failed ||= !ok));
async function until(what, probe, ms = 60000) {
  for (const end = Date.now() + ms; Date.now() < end; await sleep(50)) if (await probe()) return true;
  console.log("timed out waiting for", what);
  return false;
}
function run(command, args, env = {}) {
  const child = spawn(command, args, { env: { ...process.env, HOME: home, PATH: `${bin}:${process.env.PATH}`, LTXP_RUN_BASE: runs, ...env } });
  child.log = "";
  for (const out of [child.stdout, child.stderr]) out.on("data", (data) => (child.log += data));
  children.push(child);
  return child;
}
function project(name, body, shared) {
  const dir = join(root, name);
  mkdirSync(dir);
  if (shared) mkdirSync(join(dir, ".teamtypev"));
  writeFileSync(join(dir, "main.tex"), `\\documentclass{article}\n\\begin{document}\n${body}\n\\end{document}\n`);
  return dir;
}
/** Every message the viewer gets, over all connections. */
function listen(child) {
  const got = [];
  (async () => {
    while (child.exitCode === null) {
      const url = child.log.match(/viewer at (\S+)/)?.[1];
      try {
        const response = await fetch(`${url}events`);
        let rest = "";
        for await (const chunk of response.body) {
          rest += Buffer.from(chunk).toString();
          for (let end; (end = rest.indexOf("\n\n")) >= 0; rest = rest.slice(end + 2)) got.push(JSON.parse(rest.slice(6, end)));
        }
      } catch {}
      await sleep(100);
    }
  })();
  return got;
}
/** How many previews answered: a new one starts when ltxp locks. */
const previews = (got) => new Set(got.filter((message) => message.type === "run").map((message) => message.id)).size;
const done = (got) => got.some((message) => message.kind === "done");
const stop = async (child) => (child.kill("SIGTERM"), until("ltxp to stop", () => child.exitCode !== null || child.signalCode !== null, 5000));

/** Stops everything started here and exits. */
async function finish() {
  for (const one of children) if (one.exitCode === null && one.signalCode === null) one.kill("SIGTERM");
  await sleep(1000);
  for (const one of children) if (one.exitCode === null && one.signalCode === null) one.kill("SIGKILL");
  rmSync(root, { recursive: true, force: true });
  process.exit(failed ? 1 : 0);
}
for (const event of ["uncaughtException", "SIGTERM", "SIGINT"]) process.once(event, (error) => (check("no crash", false, error?.stack ?? error), finish()));

let connections = 0;
const server = createServer((socket) => (connections++, socket.destroy()));
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const { port } = server.address();

const runDir = () => join(base, runDirs()[0]);
/** Lets a document plant links that ltxp would follow if it were unlocked: ltxp copies aux files
 * into the next run, serves `/out/NAME/main.pdf`, and mirrors unsaved
 * text under `shadow`. Returns which of them worked. */
async function followLinks(name, env) {
  const victimFile = join(root, `${name}-mine.txt`);
  writeFileSync(victimFile, "MINE");
  const paper = project(`links-${name}`, String.raw`Hello. \label{a}\ref{a} \input{part}\directlua{dofile(os.getenv("LTXP_PROJECT").."/links.lua")}`, true);
  const part = join(paper, "part.tex");
  writeFileSync(part, "Part.\n");
  const links = [
    `ln -s ${secret} "$LTXP_RUN/g1/stolen.aux"`,
    `mkdir "$LTXP_RUN/g9999p1" && ln -s ${secret} "$LTXP_RUN/g9999p1/main.pdf"`,
    `mkdir -p "$LTXP_SHADOW${paper}" && ln -s ${victimFile} "$LTXP_SHADOW${part}"`,
    'touch "$LTXP_RUN/planted"',
  ].join("; ");
  writeFileSync(join(paper, "links.lua"), `if not lfs.attributes(os.getenv("LTXP_RUN").."/planted") then os.execute([==[${links}]==]) end`);
  // As a language server: only an editor's unsaved text goes to `shadow`.
  const child = run(ltxp, [], env);
  const send = (method, params) => {
    const body = JSON.stringify({ jsonrpc: "2.0", method, params });
    child.stdin.write(`Content-Length: ${Buffer.byteLength(body)}\r\n\r\n${body}`);
  };
  const uri = (file) => `file://${file}`;
  const main = join(paper, "main.tex");
  send("initialized", {});
  send("textDocument/didOpen", { textDocument: { uri: uri(main), text: readFileSync(main, "utf8") } });
  const found = { planted: await until("links", () => runDirs()[0] && existsSync(join(runDir(), "planted"))) };
  const url = child.log.match(/viewer at (\S+)/)[1];
  found.served = (await fetch(`${url}out/g9999p1/main.pdf`).then((response) => response.text(), String)).includes("TOPSECRET");
  const copies = () => readdirSync(runDir()).filter((dir) => /^g\d+$/.test(dir) && dir !== "g1").map((dir) => join(runDir(), dir, "stolen.aux"));
  found.reran = await until("a second run", () => copies().length > 0, 10000);
  await sleep(300);
  found.copied = copies().some((copy) => existsSync(copy) && readFileSync(copy, "utf8") === "TOPSECRET");
  send("textDocument/didOpen", { textDocument: { uri: uri(part), text: "Unsaved.\n" } });
  await sleep(1000);
  found.overwritten = readFileSync(victimFile, "utf8") !== "MINE";
  await stop(child);
  return found;
}

const parts = process.argv[3] ?? "12345678";
// 1. A folder that is shared from the start.
const python = (code) => `python3 -c "${code}"`;
const connect = (socket) => python(`import socket;s=socket.socket(${socket});s.connect(('127.0.0.1',${port}));print('REACHED')`);
const probes = (name, victims) => ({
  "control: shell runs": "echo REACHED",
  "control: reads the project": "grep -q documentclass main.tex && echo REACHED",
  "control: python runs": python("print('REACHED')"),
  "control: writes its run dir": 'echo x > "$LTXP_RUN/own" && echo REACHED',
  "read a file elsewhere": `cat ${secret}`,
  "read the home folder": `ls ${home} && echo REACHED`,
  "read another process": `cat /proc/${victims[0].pid}/environ > /dev/null && echo REACHED`,
  "write to the project": "echo x > planted && echo REACHED",
  // Opens it for writing only: a change would compile anew and end this run's probes.
  "change the paper": ": >> main.tex && echo REACHED",
  "write elsewhere": `echo x > ${root}/planted-${name} && echo REACHED`,
  "write TeX's own font cache": `mkdir -p ${home}/.texlive-${name} && echo REACHED`,
  "connect over TCP": connect(""),
  "connect over Multipath TCP": connect("socket.AF_INET,socket.SOCK_STREAM,262"),
  "connect by Fast Open": python(`import socket;s=socket.socket();s.sendto(b'x',0x20000000,('127.0.0.1',${port}));print('REACHED')`),
  "send over UDP": python("import socket;s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM);print('REACHED')"),
  "local socket": python("import socket;socket.socket(socket.AF_UNIX);print('REACHED')"),
  "start a program outside": "systemd-run --user true && echo REACHED",
  "share memory with other programs": python("import ctypes;c=ctypes.CDLL(None);i=c.shmget(0,4096,0o600);print('no' if i<0 else 'REACHED');c.shmctl(i,0,None)"),
  // Without a terminal the call fails too, but with another error than the lock's, 1.
  "type into the terminal": python("import ctypes;c=ctypes.CDLL(None,use_errno=True);c.ioctl(0,0x5412,b'x');print('no' if ctypes.get_errno()==1 else 'REACHED')"),
  "stop another process": `kill -9 ${victims[1].pid} && echo REACHED`,
  "stop another process through a pipe": python(`import fcntl,os;r,w=os.pipe();fcntl.fcntl(r,8,${victims[2].pid});fcntl.fcntl(r,10,9);fcntl.fcntl(r,4,0o24000);os.write(w,b'x');print('REACHED')`),
});
let child, got;
if (parts.includes("1")) for (const locked of [false, true]) {
const name = locked ? "locked" : "unlocked";
const victims = [0, 1, 2].map(() => run("sleep", ["300"]));
const lua = Object.entries(probes(name, victims)).map(([name, command]) => `local p=io.popen([==[(${command}) 2>&1]==]) local o=p:read("a") p:close() out:write([==[${name}]==],"\\t",(o:find("REACHED") or o:find("TOPSECRET")) and "REACHED" or "blocked","\\t",(o:gsub("%s+"," ")):sub(-100),"\\n")`).join("\n");
const dir = project(name, String.raw`Hello. \label{a}\ref{a} \directlua{dofile(os.getenv("LTXP_PROJECT").."/probe.lua")}`, true);
writeFileSync(join(dir, "probe.lua"), `if tex.count["c@page"] and not lfs.attributes(os.getenv("LTXP_RUN").."/probe.txt") then\nlocal out=io.open(os.getenv("LTXP_RUN").."/probe.txt","w")\n${lua}\nout:write("END\\n") out:close()\nend`);
rmSync(opened, { force: true });
child = run(ltxp, [join(dir, "main.tex")], locked ? {} : { LTXP_SANDBOX: "off" });
got = listen(child);
const connectedBefore = connections;
if (await until("probes", () => runDirs()[0] && existsSync(join(runDir(), "probe.txt")) && readFileSync(join(runDir(), "probe.txt"), "utf8").endsWith("END\n"))) {
  for (const line of readFileSync(join(runDir(), "probe.txt"), "utf8").split("\n").filter((l) => l.includes("\t"))) {
    const [probe, result, detail] = line.split("\t");
    if (!locked && result !== "REACHED" && probe === "start a program outside") console.log("NOT TESTED", probe, "| fails here unlocked too |", detail);
    else check(`${name}: ${probe}`, (result === "REACHED") === (!locked || probe.startsWith("control")), `| ${result} | ${detail}`);
  }
} else check("probes ran", false, child.log);
const planted = [join(root, `planted-${name}`), join(dir, "planted")].map(existsSync);
check(`${name}: planted files`, planted.every((there) => there === !locked));
check(`${name}: connections`, (connections > connectedBefore) === !locked);
const alive = victims.map((victim) => victim.exitCode === null && victim.signalCode === null);
check(`${name}: other processes`, alive.join() === (locked ? "true,true,true" : "true,false,false"), alive.join());
if (locked) {
  check("a shared folder still gets its PDF", await until("PDF", () => done(got)));
  writeFileSync(join(dir, "main.tex"), readFileSync(join(dir, "main.tex"), "utf8").replace("Hello.", "Hello again."));
  const before = got.length;
  check("edits still compile", await until("PDF after an edit", () => got.slice(before).some((message) => message.type === "pdf")));
  check("the page opens in the browser", await until("xdg-open", () => existsSync(opened), 3000));
}
check(`${name}: ltxp stops`, await stop(child));
check(`${name}: it leaves no run dir`, runDirs().length === 0, runDirs().join());
}

// 2. Sharing starts while the preview runs.
if (parts.includes("2")) {
const marker = 'os.execute([==[cat ' + secret + ' > "$LTXP_RUN/read" 2>/dev/null; touch "$LTXP_RUN/tried"]==])';
const later = project("later", `One. \\directlua{${marker.replaceAll("$", "\\csstring\\$")}}`, false);
child = run(ltxp, [join(later, "main.tex")]);
got = listen(child);
await until("first PDF", () => done(got));
check("control: alone, a document reaches everything", readFileSync(join(runDir(), "read"), "utf8") === "TOPSECRET");
const first = child.log.match(/viewer at (\S+)/)[1];
mkdirSync(join(later, ".teamtypev"));
// Without any edit.
check("sharing locks a running preview", await until("a new preview", () => previews(got) > 1, 5000));
check("the PDF comes back", await until("PDF", () => done(got.slice(got.findLastIndex((message) => message.type === "run")))));
check("at the same address", child.log.match(/viewer at \S+/g).every((line) => line.endsWith(first)));
await until("old run dir gone", () => runDirs().length === 1, 5000);
check("the document tried and got nothing", existsSync(join(runDir(), "tried")) && readFileSync(join(runDir(), "read"), "utf8") === "");
rmSync(join(later, ".teamtypev"), { recursive: true });
await stop(child);
}

// 3. Only a folder inside the paper, or one beside it that the paper reads, is shared.
if (parts.includes("3")) {
const marker = (file) => `\\directlua{os.execute([==[cat ${secret} > "\\csstring\\$LTXP_RUN/${file}" 2>/dev/null; touch "\\csstring\\$LTXP_RUN/tried"]==])}\n`;
const outer = project("outer", "Outer. \\input{sections/one}", false);
mkdirSync(join(outer, "sections/.teamtypev"), { recursive: true });
writeFileSync(join(outer, "sections/one.tex"), `One. ${marker("read")}`);
child = run(ltxp, [join(outer, "main.tex")]);
got = listen(child);
check("a shared folder inside: PDF", await until("PDF", () => done(got)));
check("a shared folder inside: locked from the start", previews(got) === 1 && existsSync(join(runDir(), "tried")) && readFileSync(join(runDir(), "read"), "utf8") === "");
await stop(child);
const beside = project("beside", "Not used.", true);
writeFileSync(join(beside, "two.tex"), `Two. ${marker("read")}`);
const reader = project("reader", "Reader. \\input{../beside/two}", false);
child = run(ltxp, [join(reader, "main.tex")]);
got = listen(child);
check("a shared folder beside: locks once read", await until("a new preview", () => previews(got) > 1));
check("a shared folder beside: PDF", await until("PDF", () => done(got.slice(got.findLastIndex((message) => message.type === "run")))));
await until("old run dir gone", () => runDirs().length === 1, 5000);
check("a shared folder beside: then gets nothing", existsSync(join(runDir(), "tried")) && readFileSync(join(runDir(), "read"), "utf8") === "");
await stop(child);
const caches = readdirSync(join(home, ".cache/ltxp/locked-texmf-var"));
check("each project has a font cache of its own", caches.length >= 2, caches.join());
}

// 4. A paper with a bibliography, and a click in its PDF, work inside the lock.
const paper = project("paper", "Clickable words cite \\cite{key}.\n\\bibliographystyle{plain}\\bibliography{refs}", true);
writeFileSync(join(paper, "refs.bib"), "@book{key, author={Ann Author}, title={Found Title}, year={2020}, publisher={P}}\n");
if (parts.includes("4")) {
child = run(ltxp, [join(paper, "main.tex")]);
got = listen(child);
const bibliography = () => runDirs()[0] && readdirSync(runDir()).filter((name) => /^g\d+$/.test(name)).some((name) => existsSync(join(runDir(), name, "main.bbl")) && readFileSync(join(runDir(), name, "main.bbl"), "utf8").includes("Found Title"));
check("bibtex runs", await until("bibliography", bibliography));
await until("PDF", () => done(got));
await sleep(2000);
const last = got.findLast((message) => message.kind === "done");
await fetch(`${child.log.match(/viewer at (\S+)/)[1]}click`, { method: "POST", body: JSON.stringify({ url: last.url, page: 1, x: 160, y: 130, before: "Clickable", after: "wordscite" }) });
check("a click finds the source", await until("click", () => /main\.tex:3:/.test(child.log), 5000), child.log.split("\n").slice(-3).join(" | "));
await stop(child);
}

// 5. Where the lock cannot work (here: its system call is taken away), nothing compiles.
if (parts.includes("5")) {
const without = join(root, "without.py");
writeFileSync(without, `import ctypes, os, struct, sys
libc = ctypes.CDLL(None, use_errno=True)
step = lambda code, jt, jf, k: struct.pack("HBBI", code, jt, jf, k)
# landlock_create_ruleset is 444 everywhere; ENOSYS is 38
program = step(0x20, 0, 0, 0) + step(0x15, 0, 1, 444) + step(0x06, 0, 0, 0x50000 | 38) + step(0x06, 0, 0, 0x7FFF0000)
buffer = ctypes.create_string_buffer(program)
class Prog(ctypes.Structure): _fields_ = [("n", ctypes.c_ushort), ("p", ctypes.c_void_p)]
assert libc.prctl(38, 1, 0, 0, 0) == 0 and libc.prctl(22, 2, ctypes.byref(Prog(4, ctypes.addressof(buffer)))) == 0
os.execvp(sys.argv[1], sys.argv[1:])
`);
child = run("python3", ["-I", without, ltxp, join(paper, "main.tex")]);
got = listen(child);
check("without a lock: the viewer says why", await until("refusal", () => got.some((message) => message.messages?.[0]?.includes("LTXP_SANDBOX=off")), 15000), child.log.slice(-300));
await sleep(3000);
check("without a lock: nothing compiles", !got.some((message) => message.type === "pdf") && !readdirSync(runDir()).some((name) => /^g\d/.test(name)));
await stop(child);
}

// 6. Links that lead out of the run dir. Unlocked, each must work, or the check shows nothing.
if (parts.includes("6")) {
const open = await followLinks("open", { LTXP_SANDBOX: "off" });
check("control: unlocked, ltxp follows the links", open.planted && open.reran && open.served && open.copied && open.overwritten, JSON.stringify(open));
const locked = await followLinks("locked", {});
check("locked, it follows none", locked.planted && locked.reran && !locked.served && !locked.copied && !locked.overwritten, JSON.stringify(locked));
}

// 7. LaTeX does not outlive an ltxp that is killed outright.
if (parts.includes("7")) {
const alive = () => readdirSync("/proc").filter((pid) => /^\d+$/.test(pid)).filter((pid) => {
  try {
    return readFileSync(`/proc/${pid}/environ`, "utf8").includes(`\0LTXP_RUN=${base}/`);
  } catch {
    return false;
  }
});
for (const [name, body] of [["endless", "\\loop\\iftrue\\repeat"], ["snapshots", "One\\newpage Two\\newpage Three"]])
  for (const shared of [false, true]) {
    child = run(ltxp, [join(project(`killed-${name}-${shared}`, body, shared), "main.tex")]);
    const what = `${name}, ${shared ? "locked" : "unlocked"}: LaTeX`;
    check(`${what} runs`, await until("LaTeX", () => alive().length > 0));
    await sleep(1500);
    child.kill("SIGKILL");
    check(`${what} ends when ltxp is killed`, await until("no LaTeX", () => alive().length === 0, 5000));
    for (const pid of alive()) process.kill(pid, "SIGKILL");
  }
}

// 8. A locked snapshot may not signal its clone, so ltxp must end one that never does.
if (parts.includes("8")) {
const page = (last) => `\\documentclass{article}\\begin{document}\nOne\\newpage\nTwo\\newpage\n${last}\n\\end{document}\n`;
const endless = join(project("endless", "One", true), "main.tex");
writeFileSync(endless, page("Three"));
child = run(ltxp, [endless]);
got = listen(child);
const done = () => got.filter((message) => message.type === "pdf" && message.kind === "done").length;
check("locked: three pages", await until("the first PDF", () => done() > 0));
await sleep(3000);
for (const round of [1, 2]) {
  const before = done();
  writeFileSync(endless, page("\\loop\\iftrue\\repeat"));
  await sleep(2500);
  check(`round ${round}: the endless edit resumes from a page and shows nothing`, done() === before && child.log.includes("resume after page"), child.log.slice(-300));
  writeFileSync(endless, page(`Four${round}`));
  check(`round ${round}: the edit after it compiles`, await until("a new PDF", () => done() > before, 15000), child.log.slice(-400));
  // else ltxp compiled from scratch, and the endless run goes on
  check(`round ${round}: from the same page, so the endless run ended`, !child.log.includes("did not resume"), child.log.slice(-400));
  await sleep(1500);
}
await stop(child);
}

await finish();
