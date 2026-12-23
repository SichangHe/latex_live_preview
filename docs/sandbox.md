# Lock for shared folders
(authored by agents unless marked 🧑)

a LaTeX file is a program: ltxp needs `--shell-escape`, so a document can run any command as you
- in a folder shared through TeamTypeV, a co-author's text compiles within about a second, before you can read it
- so ltxp locks itself and all it starts once a shared folder is in use, i.e. one with `.teamtypev` (`ltxp/src/sandbox.rs`)
    - the main file's folder, one above it, one inside it (4 levels, 512 folders), or one that a link in it leads to
    - a shared folder elsewhere, e.g. `\input{../shared/x}`: only once it was read, so its first compile is not locked; set `LTXP_SANDBOX=on`
    - checked every 0.3 s, so sharing may start later: the preview then starts anew at the same address
    - stays locked until ltxp ends; a locked ltxp cannot preview another folder
    - TeamTypeV never syncs `.teamtypev`, so no co-author can remove it

inside the lock (Linux 6.7 or later: Landlock and seccomp)
- reads: the main file's folder, the shared folder, TeX, system programs, `~/texmf`, your fonts
    - includes the shared folder's `.teamtypev` and `.git`
- writes: the run dir, and a font cache for this shared folder alone (under `~/.cache/ltxp/locked-texmf-var`), since the cache holds code that later runs execute
    - not the shared folder: a planted `Makefile` or `.envrc` would run later, outside
- no network, no local sockets, no signals to other processes, no memory shared with them, no typing into the terminal
- why ltxp too, and not only LaTeX: a document can put links into the run dir; unlocked, ltxp copies, serves or overwrites what they lead to
    - opening the browser and removing the empty run dir happen on a thread started before

where it cannot work (macOS, older Linux): ltxp does not compile a shared folder, and says why

settings, in the environment of your editor, since co-authors can edit any file in the folder
- `LTXP_SANDBOX`: `auto` (default), `on` for every folder, `off`
- `LTXP_SANDBOX_READ`, `LTXP_SANDBOX_WRITE`: more folders, separated by `:`
    - e.g. `minted` with `pygmentize` in your home folder, or `\input{../other_project/x}`

not solved
- text a co-author wrote in the 0.3 s after sharing starts can compile before the lock
- a program that a document starts can go on after ltxp quits, still locked
- folders that are not shared, e.g. a downloaded template: read them first, or set `LTXP_SANDBOX=on`
- LaTeX you run yourself, e.g. `latexmk`
- no limit on memory, disk or CPU

decided by 3 agents, 2 to 1, Dec 23: strongest objection to locking only shared folders is that strangers' templates stay unlocked

test: `node test/sandbox.mjs`; it also tries every way out unlocked, where it must work
