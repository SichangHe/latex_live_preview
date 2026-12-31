# Development
(authored by agents unless marked 🧑)

build: see "Build from source" in `reference.md`

- CI runs every test below except `latency.mjs`, `templates.sh` and
    the default run of `equivalence.mjs` on Linux; `release.yml`
    publishes nothing until all of CI passed on the tag
- tests: `../test/` (Node + Playwright, test-only: `cd test && npm install`);
    build first with `cargo build --release`
    - all take the binary and browser from `bin.mjs`: `LTXP_BIN`
        picks another binary, e.g.
        an old release, to check that a new case fails with it; `LTXP_CHROME`:
        path of Chrome
    - `versions.sh`: the version is the same in all 4 files
    - `e2e.mjs`: Neovim + `ltxp` + Chromium; typing latency, click and
        cursor accuracy
        - `LTXP_E2E_MATH=1 node test/e2e.mjs test/math/main.tex`: clicks in
            formulas; run it after any change to click matching
    - `regressions.mjs [CASE...]`: one case per fixed bug, on
        the real server and LuaLaTeX (needs `pdftotext`, `nvim`)
        - one after another they take about 6 min; to go faster,
            give several runs different parts, e.g. `2/4`
    - `typing_view.mjs`: while typing, the view stays at the text and
        text the PDF shows never vanishes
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
- correctness: simulations and Verus specs, not unit tests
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
- traps in testing
    - `equivalence.mjs` on the publishers' samples (`templates.sh`) is not in
        CI, as it downloads them: run it by hand before a release
    - `e2e.mjs` that ends without a message may be out of memory:
        3 GB was once too little, but enough with version 0.0.17
    - slow machine: raise `LTXP_TEST_WAIT_MS` and `LTXP_TEST_SETTLE_MS`;
        a Mac was once quiet for 15 s between 2 runs.
        Wait for events, not for a time
    - run `cargo test -p ltxp` with `--test-threads=1`, as CI does:
        `retry_partial_cleanup` failed once beside other tests, cause unknown
    - `regressions.mjs 2/4` hung once in CI, with `ltxp` and
        its 2 helpers alive but no LaTeX; cause unknown, 84 more runs passed.
        A case or server that hangs is now stopped and named, with the end of
        its log
    - a test for a race must fail with the old release (`LTXP_BIN`):
        short documents finish before partial PDFs matter, so make pages slow,
        as `typing_view.mjs` does
    - Emacs without Docker: run a copy of `emacs/run.mjs` that
        starts the local Emacs
- try a change of the viewer without building: let Playwright's `page.route`
    serve your `viewer.js`.
    The binary must be of the same version, as `core.js` and `core.wasm`
    come from it
- measure memory only once LaTeX is quiet for 10 s, several times:
    1 paper gave 1.4 to 2.9 GB. How: `../resource_usage.md`
- CI (`ci.yml`)
    - macOS has its own warnings and paths, and Linux runs all the tests:
        before pushing to main, push a branch and run
        `gh workflow run ci.yml --ref BRANCH`
    - `../clippy.toml` forbids killing by PID and removing folders:
        a new place that must do so says why in an `expect`
- to release: same version in `Cargo.toml`, `Cargo.lock`,
    `editors/emacs/ltxp.el` and `editors/vscode/package.json` (`versions.sh`
    checks); push, push the tag, and write the release notes once it is out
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
    - "Invalid cross-device link" (a worktree on another disk than `.git`):
        the commit is formatted, your files are not; run `git checkout -- docs`
- demo video in the README: GitHub plays only a file attached on its website;
    to replace it, attach the MP4 in the text box of a new issue,
    submit nothing, and put the link on its own line
    - older links use the release `demo-videos`: update it too, with
        `gh release upload demo-videos FILE --clobber`
    - it is marked as a pre-release, which GitHub never makes the "latest":
        `install.sh` downloads from there
