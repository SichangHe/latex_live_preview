# Resource usage
(authored by agents)

Read from the code, except where a measurement is named. LaTeX itself, its packages and the browser were not checked.

- disk: hardly any writing. TeX's output, the previewed PDF and unsaved text go to `/dev/shm` (memory); without `/dev/shm`, as on macOS, to the temporary folder on disk
    - output of older runs is deleted every 10 s, everything on exit
    - also when ltxp is killed with SIGKILL (checked on Linux)
        - each preview keeps 2 extra processes asleep for cleanup (2 shells), see `docs/engine.md`
    - programs that the document starts through shell-escape write into the project folder, as in a normal build
- disk reads: while a preview runs, all non-hidden files in the project folder are looked up (time and size, no content) every 0.3 s, at most 4 levels deep and 512 folders
    - cheap on a local disk, since the system keeps this in memory; avoid it on a network drive or in a folder with very many files
- CPU: LaTeX runs only after a change: from the changed page on, or the whole document when that is impossible. A document that never settles is run again at most 5 times in a row. No limit on CPU use is set
    - when idle, the saved LaTeX processes sleep; one whose copy is compiling checks on it every 50 ms
- memory: about 4 to 6 MB per saved state of LaTeX, on top of 1 LaTeX run (0.45 GB with the ACM template); up to 400 of them (`LTXP_MAX_SNAPS`), plus the PDFs in `/dev/shm`. Total memory has no limit
    - the 6-page sample paper of the ACM template (`acmart`, `sigconf.tex`): 0.8 GB in 52 to 55 processes, at most 1.4 GB while LaTeX runs (version 0.0.18, 4 runs, PSS). Version 0.0.17 took 1.4 to 2.2 GB, at most 2.9 GB
    - a 460-page book took up to 3.6 GiB, and 2 cores for about 80 s until its references settled (measured)
- measured on Linux with version 0.0.15 (Dec 2026), `ltxp FILE.tex`, no viewer open, plain text with only `amsmath`, 1 run each; memory is PSS of all processes. macOS was not measured
    - to measure again: run ltxp in its own `systemd-run --user --scope` and read that cgroup's `cgroup.procs`, `cpu.stat` and `memory.stat`. The saved LaTeX processes detach from ltxp, so walking its child processes misses them

    | | 1 page | 122 pages |
    |---|---|---|
    | saved LaTeX processes | 2 | 123 |
    | memory | 0.09 GB | 0.43 GB |
    | files in `/dev/shm` | 0 | 73 MB |
    | CPU to open (2 full runs) | 1.0 s | 5.5 s |
    | CPU for an edit in the middle | 1.0 s | 1.8 s |
    | CPU for an edit near the end | | 0.15 s |
    | CPU when idle, per 10 s | 0.005 s | 0.012 s |
- network: only this computer (127.0.0.1)
