# Engine
(authored by agents unless marked 🧑)

Terms: see `ubiquitous-language.md`.

goal: edit → updated page in a browser in ~0.1–0.2 s, independent of
document length
- full compiles take seconds for long docs, so only pages from the edit on
    are recompiled

why LuaLaTeX
- Lua callbacks let us own file reading and hook page shipout
- a native module loaded via `package.loadlib` (needs `--shell-escape`)
    gives `fork`
- Tectonic/XeTeX/pdfTeX have no such hooks

pieces
- `ltxpfork/` (Rust cdylib `libltxpfork.so`): fork with recorded fd offsets,
    detach, FIFO, `_exit`
    - Lua API functions are declared by hand and
        resolved against LuaTeX at load time
    - found as `LTXP_NATIVE`, else next to the `ltxp` binary, else
        `../lib/ltxp/`
- `engine/driver.lua`: loaded by `\directlua` before `\input{main}`
- `ltxp_core/src/sched.rs`: pure scheduler (which snapshot to resume,
    staleness, first changed page, thinning, watchdog); takes events/edits,
    returns `Action`s
- `ltxp/src/engine.rs`: I/O shell that parses driver events,
    carries out `Action`s (FIFO writes, kills, spawning), owned by
    the server actor

driver
- `open_read_file`: reads whole files into memory (shadow copy first),
    serves lines
    - shadows are found by real path, as TeX may name a file through `..` or
        a symlink
    - records max-read per file
    - resumed clones reload the content of still-open files and
        continue at the same line
- snapshots are forked at three kinds of points, keyed (pages shipped,
    paragraphs since)
    - `begindocument/end` hook: key (0, 0), so page-1 edits skip the preamble
    - `buildpage_filter` with `hmode_par` (a paragraph joined the page):
        only if ≥ `PAR_SNAP_GAP_S` (50 ms) since the last snapshot, so
        an edit mid-page resumes near it
        - e.g.
            ACM sample page 1 typesets in ~390 ms, mostly loading fonts on
            first use; paragraph snapshots skip that
    - `finish_pdfpage`: after each page
- `finish_pdfpage` also fires for form XObjects (`shippingout` false:
    embedded PDF figures, saved boxes); those are ignored, so
    page counts match PDF pages
    - counting them made `first_changed` point past the edited page;
        the viewer then kept that page stale until a later full run
- fork a finisher after a page if ≥ `FINISH_GAP_S` since the last one
- finisher ends at the next `buildpage_filter` via `tex.finish`
    - calling it inside `finish_pdfpage` drops the page just shipped
- `wrapup_run`: outputs are closed; emit `done`/`partial` then `_exit`,
    skipping ~30 ms teardown
- clones stop Lua GC: a collection touches the whole inherited heap and
    forces copy-on-write of it
- events go to FIFO `ev` as `GEN KIND ...` lines

server-side engine
- edit(file, line): resume the latest non-stale snapshot;
    drop stale ones after sending `go`
    - none: cold gen
- a compiling process that dies (crash, out of memory) is found by
    polling its PID each second, reported, and nothing counts as
    compiling any more
    - the report quotes the last line on its stderr, e.g.
        a locale that the machine lacks; only for a cold gen, since
        its forks share that stderr
    - parked snapshots reap their clones while polling for commands, so
        a dead one cannot linger as a zombie and look alive
- cold gens keep existing snapshots until they have passed them, then
    drop them
    - one left over keeps the memory of its whole run, 0.45 GB with `acmart`
- before the first snapshot the driver collects Lua garbage: later,
    a collection makes the kernel copy the heap that the snapshots share
    - `collectgarbage("restart")` begins a collection too:
        call it only after a `stop`
- only events of the current gen count; older gens' snapshots are told to
    quit
- snapshots ~4 to 6 MB each: above `LTXP_MAX_SNAPS` (400)
    drop paragraph snapshots and keep page ends of pages divisible by
    a doubling stride
- latency check: `test/latency.mjs DIR MAIN EDIT LINE [N]` types keys through
    the real server (`LTXP_VIEWER=1`: until the browser shows them;
    `LTXP_DEBUG=1`: timestamped engine events)

server (`ltxp/src/main.rs`): one actor thread owns all state
- stdin (LSP), event FIFO, HTTP connections, timers,
    SyncTeX workers send it `Msg`s
- diagnostics: `-file-line-error` lines of the done log
    - `max_print_line` is raised, or TeX wraps them at 79 columns
- GC of old run dirs every 10 s more
- [engine/processes.md](engine/processes.md): output dirs, starting, killing,
    cleaning up; read before touching any of these
- [engine/reruns.md](engine/reruns.md): cross-references, bibtex, files that
    change on disk

measured (generated docs, this machine)
- 256 pages: cold 5.5 s; edit at page 170 → partial PDF ~0.14 s;
    finisher's PDF close ~60 ms of that
- keystroke → page on screen ~0.22 s through Neovim and Chromium
