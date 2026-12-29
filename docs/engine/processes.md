# Processes and their files
(authored by agents unless marked 🧑)

Terms: see `../ubiquitous-language.md`. Overview: `../engine.md`.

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
- macOS has no `/proc`: an output dir reached through `/proc/self/fd/N`
    worked on Linux only, hence a cwd per process
- newer LaTeX looks up `../x` with `kpse.find_file` from TeX's cwd,
    here the output dir, and finds nothing: the driver adds the project dir to
    `\input@path`

starting and stopping
- starting another generation cancels the previous one through its parent
    - the server owns the cold child until it waits for it
    - a parked snapshot waits for its clone and the command FIFO.
        The next command stops any still-waitable clone before starting
        another. Eviction of that parent waits until the next generation
    - a locked TeX process may not send signals (`../sandbox.md`), so
        ltxp also kills the clone itself.
        Its PID comes through the event FIFO, where a document can write too:
        only a member of the group below is killed, never the guard
    - both helpers start on a thread that is never locked, since
        a locked one cannot remove the run dir
- shutdown, SIGTERM/SIGHUP/SIGINT and stdin EOF stop TeX and
    bibliography tools and remove the run dir before the server replies or
    exits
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
- tried and dropped: 1 helper that runs `setsid sh` on EOF to clean up
    - it could exit before its cleanup child finished, and
        needs a separate program that starts sessions
- `kill(pid, 0)` failing does not mean the process is gone:
    a sandbox may forbid signals. Only "no such process" (ESRCH) counts
- never trust a saved PID or a folder's name when killing or deleting:
    PIDs are reused.
    `../../clippy.toml` refuses both in Rust; shell code and `driver.lua`
    rest on this note
- a file in `store/` with 1 link may be about to be linked:
    the clean-up spares new ones
