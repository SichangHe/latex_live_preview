// Inside VS Code, run by suite.cjs: "Open preview" in a file of a second paper asks, and switches
// only if the button is pressed.
const fs = require("node:fs");
const path = require("node:path");
const vscode = require("vscode");

const tex = (word) => `\\documentclass{article}\n\\begin{document}\n${word}\n\\end{document}\n`;

/** `shown()` gives the text of the latest PDF of the preview now running, or "". */
async function run({ until, sleep, shown }) {
  await vscode.commands.executeCommand("ltxp.stop");
  const dir = path.join(process.env.LTXP_TEST_DIR, "two");
  fs.mkdirSync(dir);
  fs.writeFileSync(path.join(dir, "a.tex"), tex("alphaword"));
  fs.writeFileSync(path.join(dir, "b.tex"), tex("bravoword"));
  const open = async (name) => vscode.window.showTextDocument(await vscode.workspace.openTextDocument(path.join(dir, name)));

  // An unsaved file has no preview, and must not keep a saved one from having it.
  await vscode.window.showTextDocument(await vscode.workspace.openTextDocument({ language: "latex", content: tex("unsaved") }));
  void vscode.commands.executeCommand("ltxp.openPreview"); // does not end: it waits on its message
  await sleep(3000);
  await vscode.commands.executeCommand("notifications.clearAll");

  await open("a.tex");
  await vscode.commands.executeCommand("ltxp.openPreview");
  await until("first paper", async () => (await shown()).includes("alphaword"));

  await open("b.tex");
  for (const [button, word] of [["notifications.clearAll", "alphaword"], ["notification.acceptPrimaryAction", "bravoword"]]) {
    await vscode.commands.executeCommand("notifications.clearAll");
    const opened = vscode.commands.executeCommand("ltxp.openPreview");
    const early = await Promise.race([opened.then(() => true), sleep(3000)]);
    if (early) throw new Error("the second paper opened without a question");
    await vscode.commands.executeCommand(button);
    await opened;
    await until(`${word} after ${button}`, async () => (await shown()).includes(word), 30000);
  }
  await vscode.commands.executeCommand("ltxp.stop");
}

module.exports = { run };
