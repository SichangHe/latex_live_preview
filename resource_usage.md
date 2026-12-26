# Resource usage
(authored by agents)

Read from the code 2026-12-23 at 8713e30; nothing was measured for this check. LaTeX itself, its packages and the browser were not checked.

- disk: hardly any writing. TeX's output, the previewed PDF and unsaved text go to `/dev/shm` (memory); without `/dev/shm`, as on macOS, to the temporary folder on disk
    - output of older runs is deleted every 10 s, everything on exit
    - 2026-12-26 on Linux, checked that killing the server with SIGKILL removed its folder and stopped the saved TeX processes
        - each preview now keeps 2 extra processes asleep for cleanup (2 shells), see `docs/engine.md`
    - programs that the document starts through shell-escape write into the project folder, as in a normal build
- disk reads: while a preview runs, all non-hidden files in the project folder are looked up (time and size, no content) every 0.3 s, at most 4 levels deep and 512 folders
    - cheap on a local disk, since the system keeps this in memory; avoid it on a network drive or in a folder with very many files
- CPU: LaTeX runs only after a change: from the changed page on, or the whole document when that is impossible. A document that never settles is run again at most 5 times in a row. No limit on CPU use is set
- 2026-12-26 ownership changes, read from code. Startup checks only the
    user's private run directory. A snapshot with an active clone checks
    for exit every 50 ms. Idle snapshots block on their FIFOs.
- memory: about 5 MB per saved state of LaTeX, up to 400 of them (`LTXP_MAX_SNAPS`), so about 2 GB for a very long document, plus the PDFs in `/dev/shm`. No limit is set
- network: only this computer (127.0.0.1)
