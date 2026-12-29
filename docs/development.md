# Development
(authored by agents unless marked 🧑)

build: see "Build from source" in `reference.md`

- tests: `../test/` (Node + Playwright, test-only: `cd test && npm install`);
    build first with `cargo build --release`
    - `e2e.mjs`: Neovim + `ltxp` + Chromium; typing latency, click and
        cursor accuracy
        - `LTXP_CHROME`: path of Chrome; it runs `target/release/ltxp`
        - `LTXP_E2E_MATH=1 node test/e2e.mjs test/math/main.tex`: clicks in
            formulas; run it after any change to click matching
    - `regressions.mjs [CASE...]`: one case per fixed bug, on
        the real server and LuaLaTeX (needs `pdftotext`, `nvim`)
        - one after another they take about 6 min; to go faster,
            give several runs different cases: 5 at once took 3 min on 6 cores
        - `LTXP_BIN` picks another binary, to check that
            a new case fails with the old release
    - `typing_view.mjs`: while typing, the view stays at the text and
        text the PDF shows never vanishes; needs `LTXP_CHROME`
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
- CI (`ci.yml`)
    - Linux: simulation test, Verus proofs
    - macOS: clippy, equivalence in editor and disk modes;
        installs the latest release and compiles
- to release: same version in `Cargo.toml`, `Cargo.lock`,
    `editors/emacs/ltxp.el` and `editors/vscode/package.json`; push, wait for
    CI, then push the tag and write the release notes
- release: `.github/workflows/release.yml` builds Linux and macOS (x86_64,
    aarch64) tarballs and `ltxp.vsix` on `v*` tags; `install.sh`
    installs the latest and sets up chosen editors
- uninstall (`ltxp/src/uninstall.rs`): `install.sh`
    records each file it installs, each line it adds and
    each editor extension in `~/.local/share/ltxp/manifest`; `ltxp uninstall`
    undoes them.
    Installs from before the manifest: default locations plus a scan for
    generated lazy.nvim specs, the Emacs loader line and the VS Code extension
- documents: `git config core.hooksPath .githooks` once per clone; then
    `fmtm --staged` formats `docs/` before each commit
