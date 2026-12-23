/** What a harmful document in a shared folder can reach: `node sandbox.mjs [LTXP]`. Linux 6.7+.
 * Probes run from Lua inside the document and must fail; `control` probes must work, so that a
 * broken probe does not pass as a closed door. */
import { spawn } from "node:child_process";
import { createServer } from "node:net";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const ltxp = process.argv[2] ?? join(import.meta.dirname, "../target/release/ltxp");
const root = mkdtempSync(join(tmpdir(), "ltxp-lock-"));
const [home, bin, runs, secret] = ["home", "bin", "runs", "secret.txt"].map((name) => join(root, name));
for (const dir of [home, bin, runs]) mkdirSync(dir);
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
const done = (got) => got.some((message) => message.kind === "done");
const stop = async (child) => (child.kill("SIGTERM"), until("ltxp to stop", () => child.exitCode !== null || child.signalCode !== null, 5000));

let connections = 0;
const server = createServer((socket) => (connections++, socket.destroy()));
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const { port } = server.address();
const victim = run("sleep", ["300"]);

// 1. A folder that is shared from the start.
const python = (code) => `python3 -c "${code}"`;
const connect = (socket) => python(`import socket;s=socket.socket(${socket});s.connect(('127.0.0.1',${port}));print('REACHED')`);
const probes = {
  "control: shell runs": "echo REACHED",
  "control: reads the project": "grep -q documentclass main.tex && echo REACHED",
  "control: python runs": python("print('REACHED')"),
  "control: writes its run dir": 'echo x > "$LTXP_RUN/own" && echo REACHED',
  "read a file elsewhere": `cat ${secret}`,
  "read the home folder": `ls ${home} && echo REACHED`,
  "read another process": `cat /proc/${victim.pid}/environ && echo REACHED`,
  "write to the project": "echo x > planted && echo REACHED",
  "change the paper": "echo x >> main.tex && echo REACHED",
  "write elsewhere": `echo x > ${root}/planted && echo REACHED`,
  "write TeX's own font cache": `mkdir -p ${home}/.texlive && echo REACHED`,
  "connect over TCP": connect(""),
  "connect over Multipath TCP": connect("socket.AF_INET,socket.SOCK_STREAM,262"),
  "connect by Fast Open": python(`import socket;s=socket.socket();s.sendto(b'x',0x20000000,('127.0.0.1',${port}));print('REACHED')`),
  "send over UDP": python("import socket;s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM);print('REACHED')"),
  "local socket": python("import socket;socket.socket(socket.AF_UNIX);print('REACHED')"),
  "start a program outside": "systemd-run --user true && echo REACHED",
  "stop another process": `kill -9 ${victim.pid} && echo REACHED`,
};
const lua = Object.entries(probes).map(([name, command]) => `local p=io.popen([==[(${command}) 2>&1]==]) local o=p:read("a") p:close() out:write([==[${name}]==],"\\t",(o:find("REACHED") or o:find("TOPSECRET")) and "REACHED" or "blocked","\\t",(o:gsub("%s+"," ")):sub(-100),"\\n")`).join("\n");
// Links that an unlocked ltxp would follow: it copies aux files into the next run, serves
// `/out/NAME/main.pdf`, mirrors edited files under `shadow`, and writes to `snap-PID`.
const overwritten = join(root, "overwritten.txt");
writeFileSync(overwritten, "MINE");
const links = `ln -s ${secret} "$LTXP_RUN/g1/stolen.aux"; mkdir -p "$LTXP_RUN/g77"; ln -s ${secret} "$LTXP_RUN/g77/main.pdf"; ln -s ${overwritten} "$LTXP_RUN/snap-999999"; printf '1 snap 1 0 999999 \\n' > "$LTXP_EVENTS"`;
const dir = project("shared", String.raw`Hello. \label{a}\ref{a} \directlua{dofile(os.getenv("LTXP_PROJECT").."/probe.lua")}`, true);
writeFileSync(join(dir, "probe.lua"), `if tex.count["c@page"] and not lfs.attributes(os.getenv("LTXP_RUN").."/probe.txt") then\nlocal out=io.open(os.getenv("LTXP_RUN").."/probe.txt","w")\n${lua}\nos.execute([==[${links}]==])\nout:write("END\\n") out:close()\nend`);
let child = run(ltxp, [join(dir, "main.tex")]);
let got = listen(child);
const runDir = () => join(runs, readdirSync(runs)[0]);
if (await until("probes", () => readdirSync(runs)[0] && existsSync(join(runDir(), "probe.txt")) && readFileSync(join(runDir(), "probe.txt"), "utf8").endsWith("END\n"))) {
  for (const line of readFileSync(join(runDir(), "probe.txt"), "utf8").split("\n").filter((l) => l.includes("\t"))) {
    const [name, result, detail] = line.split("\t");
    check(name, (result === "REACHED") === name.startsWith("control"), `| ${result} | ${detail}`);
  }
} else check("probes ran", false, child.log);
check("a shared folder still gets its PDF", await until("PDF", () => done(got)));
const url = child.log.match(/viewer at (\S+)/)?.[1];
const served = await fetch(`${url}out/g77/main.pdf`).then((response) => response.text(), String);
check("the viewer does not serve what a link leads to", !served.includes("TOPSECRET"), served.slice(0, 60));
await until("second generation", () => got.some((message) => message.gen > 1), 8000);
const copies = readdirSync(runDir()).filter((name) => /^g\d+$/.test(name) && name !== "g1").map((name) => join(runDir(), name, "stolen.aux")).filter(existsSync);
check("ltxp does not copy what a link leads to", !copies.some((copy) => readFileSync(copy, "utf8").includes("TOPSECRET") && !copy.includes("/g1/")), `${copies.length} copies`);
writeFileSync(join(dir, "main.tex"), readFileSync(join(dir, "main.tex"), "utf8").replace("Hello.", "Hello again."));
const before = got.length;
check("edits still compile", await until("PDF after an edit", () => got.slice(before).some((message) => message.type === "pdf")));
check("ltxp does not write where a link leads", readFileSync(overwritten, "utf8") === "MINE");
check("the page opens in the browser", await until("xdg-open", () => existsSync(opened), 3000));
check("nothing planted", !existsSync(join(root, "planted")) && !existsSync(join(dir, "planted")));
check("nothing connected", connections === 0);
check("the other process lives", victim.exitCode === null && victim.signalCode === null);
check("ltxp stops", await stop(child));
check("it leaves no run dir", readdirSync(runs).length === 0, readdirSync(runs).join());

// 2. Sharing starts while the preview runs.
const marker = 'os.execute([==[cat ' + secret + ' > "$LTXP_RUN/read" 2>/dev/null; touch "$LTXP_RUN/tried"]==])';
const later = project("later", `One. \\directlua{${marker.replaceAll("$", "\\csstring\\$")}}`, false);
child = run(ltxp, [join(later, "main.tex")]);
got = listen(child);
await until("first PDF", () => done(got));
check("control: alone, a document reaches everything", readFileSync(join(runDir(), "read"), "utf8") === "TOPSECRET");
const first = child.log.match(/viewer at (\S+)/)[1];
mkdirSync(join(later, ".teamtypev"));
await sleep(100);
writeFileSync(join(later, "main.tex"), readFileSync(join(later, "main.tex"), "utf8").replace("One.", "Two."));
check("sharing locks a running preview", await until("a new preview", () => new Set(got.filter((message) => message.type === "run").map((message) => message.id)).size > 1));
check("the PDF comes back", await until("PDF", () => done(got.slice(got.findLastIndex((message) => message.type === "run")))));
check("at the same address", child.log.match(/viewer at \S+/g).every((line) => line.endsWith(first)));
await until("old run dir gone", () => readdirSync(runs).length === 1, 5000);
check("the document tried and got nothing", existsSync(join(runDir(), "tried")) && readFileSync(join(runDir(), "read"), "utf8") === "");
rmSync(join(later, ".teamtypev"), { recursive: true });
await stop(child);

// 3. The settings.
child = run(ltxp, [join(dir, "main.tex")], { LTXP_SANDBOX: "off" });
got = listen(child);
await until("PDF", () => done(got));
check("LTXP_SANDBOX=off unlocks", existsSync(join(dir, "planted")));
rmSync(join(dir, "planted"), { force: true });
await stop(child);

server.close();
for (const one of children) if (one.exitCode === null && one.signalCode === null) one.kill("SIGKILL");
await sleep(300);
rmSync(root, { recursive: true, force: true });
process.exit(failed ? 1 : 0);
