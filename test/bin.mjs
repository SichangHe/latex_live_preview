/** The programs under test. Every test takes them from here, so that `LTXP_BIN` and `LTXP_CHROME`
 * mean the same everywhere, and a binary that cannot run fails at once instead of hanging a test. */
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

export const BIN = path.resolve(process.env.LTXP_BIN ?? path.join(import.meta.dirname, "../target/release/ltxp"));
export const CHROME = process.env.LTXP_CHROME ?? path.join(os.homedir(), ".cache/ms-playwright/chromium-1200/chrome-linux64/chrome");

const native = `libltxpfork.${process.platform === "darwin" ? "dylib" : "so"}`;
for (const file of [BIN, path.join(path.dirname(BIN), native)]) {
  if (fs.existsSync(file) || (file !== BIN && process.env.LTXP_NATIVE)) continue;
  console.log(`cannot run the tests: ${file} not found`);
  process.exit(1);
}
