# Docs index
(authored by agents unless marked 🧑)

- `../SETUP.md`: public end-to-end setup guide (users and their AI agents)
- `ubiquitous-language.md`: terms
- `engine.md`: snapshots, generations, output isolation,
    reruns — how edits recompile fast
- `sync.md`: exact SyncTeX in both directions
- `viewer.md`: browser viewer
- `sandbox.md`: lock for folders shared through
    TeamTypeV (`ltxp/src/sandbox.rs`)
- code: `ltxp_core/` (pure logic, native + WASM), `ltxp/` (server binary),
    `ltxpfork/` (LuaTeX module), `engine/driver.lua`, `viewer/`,
    `editors/{nvim,vscode,emacs}/`
- uninstall (`ltxp/src/uninstall.rs`): `install.sh`
    records each file it installs, each line it adds and
    each editor extension in `~/.local/share/ltxp/manifest`; `ltxp uninstall`
    undoes them.
    Installs from before the manifest: default locations plus a scan for
    generated lazy.nvim specs, the Emacs loader line and the VS Code extension
- release: `.github/workflows/release.yml` builds Linux and macOS (x86_64,
    aarch64) tarballs and `ltxp.vsix` on `v*` tags; `install.sh`
    installs the latest and sets up chosen editors
- CI (`ci.yml`, macOS): equivalence in editor and disk modes;
    installs the latest release and compiles
- documents: `git config core.hooksPath .githooks` once per clone; then
    `fmtm --staged` formats `docs/` before each commit
- correctness (🧑 "simulation tests and Verus specs in place of unit tests")
    - `ltxp_core/tests/sim.rs`: seeded simulation of TeX processes,
        the event pipe, edits, crashing snapshots and a browser loading PDFs in
        any order; after each run settles,
        the newest PDF must equal a fresh layout and
        every viewer page must show it. `SIM_SEED=n` replays a run
    - `ltxp_core/tests/policy_sim.rs`: driver event lines (round trip,
        cut and corrupted lines), reruns for
        cross-references converging within the cap,
        shell-escape output never causing rebuild loops
    - Verus: functions inside `verus!` in `ltxp_core` (`best_split`,
        `pick_resume`, `mark_changed`, `keeps`, `differs`, `source_for`,
        `rerun_decision`, `disk_change`); `verify/check.sh` runs `cargo verus`
        in a container (prebuilt Verus needs glibc 2.39)
- tests: `../test/` (Node + Playwright, test-only: `cd test && npm install`);
    build first with `cargo build --release`
    - `e2e.mjs`: Neovim + `ltxp` + Chromium; typing latency, click and
        cursor accuracy
    - `regressions.mjs [CASE...]`: one case per fixed bug, on
        the real server and LuaLaTeX (needs `pdftotext`, `nvim`)
    - `equivalence.mjs DIR MAIN [EDIT]`: preview equals
        `latexmk -lualatex -f`, initially and after edits/errors
        - `LTXP_TEST_DISK=1`: no editor; edits on disk, plus a `.bib` change
        - compares every word's position and a 30 dpi rendering of every page
    - `fetch_templates.sh` then `templates.sh`: equivalence on ACM, IEEE,
        LNCS, NeurIPS, ICML, ACL, USENIX samples
    - `sandbox.mjs [LTXP [PARTS]]`: the lock for shared folders,
        see `sandbox.md`
    - `multifile/`: `\input`, `\include`, toc, bibtex fixture
    - `vscode/run.cjs` (under `xvfb-run -a`), `emacs/run.mjs`
        (docker `silex/emacs:30`): typing, cursor → preview,
        click → exact cursor in real VS Code and Emacs
