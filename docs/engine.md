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

output isolation
- each TeX process works in its own output dir (its cwd), so
    outputs never collide
    - cold gens start there; `TEXINPUTS` puts the output dir, then
        the project, first
    - `\include{chapters/x}` writes `chapters/x.aux`: `find_write_file`
        makes the sub-folders, and seeding, seed hashes and detach keep them
- a clone or finisher whose detach fails (full disk) exits at once
- detach: chdir into a new dir; copy every writable file's prefix (up to
    the offset recorded at fork, through a read handle opened before the fork)
    into it and dup it over the old fd
    - names, offsets and read handles are taken at fork:
        the parent may later rename (`main.synctex(busy)`) or delete files
    - works because TeX's outputs are append-only
    - the other files in the output dir (`main.bbl`, a `.toc`
        not yet rewritten, closed chapter `.aux` files)
        are read into memory at fork and written into the new dir
        - without them every edit of a bibtex paper lost the references and
            forced a full compile
        - a file unchanged since the last fork is not read again, so
            snapshots share its memory
        - files from 4 MiB are written once to `store/` and hard-linked,
            read-only; the driver unlinks one before TeX or Lua writes it
        - cost: a program writing such a file in the output dir by
            other means gets an error;
            alternative was keeping every snapshot's dir, but
            the parent rewrites those files
- the driver wraps `os.execute`/`io.popen`/...
    to `cd` into the project first, so shell-escape tools run and
    write there as in a normal build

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
- starting another generation cancels the previous one through its parent
    - the server owns the cold child until it waits for it
    - a parked snapshot waits for its clone and the command FIFO.
        The next command stops any still-waitable clone before starting
        another. Eviction of that parent waits until the next generation
    - a locked TeX process may not send signals (`docs/sandbox.md`), so
        ltxp also kills the clone itself.
        Its PID comes through the event FIFO, where a document can write too:
        only a member of the group below is killed, never the guard
- shutdown, SIGTERM/SIGHUP/SIGINT and stdin EOF stop TeX and
    bibliography tools and remove the run dir before the server replies or
    exits
    - both helpers start on a thread that is never locked, since
        a locked one cannot remove the run dir
    - a shell leads their process group across cold starts.
        On EOF from ltxp it signals its own group with `kill -KILL 0`, so
        no saved group number can target a later process
    - a second shell removes the run dir after both the server and
        the group leader close their pipe, even if ltxp itself died by SIGKILL
    - parked snapshots also poll the event FIFO while waiting for commands
        - if the server and both helpers die, the only reader disappears
        - parked snapshots exit without touching the run dir
        - on macOS `poll` does not report this, so
            there they stay until they are killed by hand (tried)
    - on Linux, TeX and bibliography tools launched directly by
        ltxp request SIGKILL if their parent dies, including during startup
    - on Linux and macOS, startup locks a private per-user directory in
        shared memory or temporary storage while collecting abandoned runs and
        creating a new one.
        The server and helper share a lock file beside the run.
        Collection requires its lock and a matching device and inode.
        Removing the lock file last lets the next start retry an interrupted
        removal.
- auto rerun after `done` when aux files changed vs seed,
    at most `MAX_AUTO_RERUNS` in a row
    - runs `bibtex`/`biber` first when needed; saving a `.bib` forces this
        - one that runs for over 2 minutes is killed and counts as failed
        - a running one counts as compiling and no second one starts; if
            the user typed meanwhile, its result is stale and
            it runs again after the next compile
- diagnostics: `-file-line-error` lines of the done log
    - `max_print_line` is raised, or TeX wraps them at 79 columns
- GC of old run dirs every 10 s
- disk changes (`ltxp/src/watch.rs`):
    polls mtime+size every 300 ms under the project dir (non-hidden, depth ≤ 4,
    ≤ 512 dirs); portable to macOS
    - files TeX has read are polled wherever they are
    - only watched extensions; files open in the editor are skipped, since
        the editor buffer wins
    - unchanged content (hash) is ignored, so
        tools rewriting identical files cause no loop
    - a non-input changed while
        TeX runs is applied after the run (`policy::Deferred`), never dropped
        - the run counts for 0.7 s more, as
            the watcher sees its last writes late
        - one that changed during 3 runs in a row may be written by
            TeX's own shell-escape tools: it is applied after 1, 2, 4, ...
            s, up to an hour
        - cost: such a tool keeps the preview compiling, ever more rarely;
            dropping the file left a really changed one stale
    - a removed input, gone for two polls, recompiles
    - a file closed in the editor counts from what is on disk then
    - TeX input → incremental edit from the first changed line; `.bib`
        → bibtex/biber rerun; other → cold gen seeded with
        the last done aux files

measured (generated docs, this machine)
- 256 pages: cold 5.5 s; edit at page 170 → partial PDF ~0.14 s;
    finisher's PDF close ~60 ms of that
- keystroke → page on screen ~0.22 s through Neovim and Chromium
