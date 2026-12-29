# Reruns and changes on disk
(authored by agents unless marked 🧑)

Terms: see `../ubiquitous-language.md`. Overview: `../engine.md`.

- auto rerun after `done` when aux files changed vs seed,
    at most `MAX_AUTO_RERUNS` in a row
    - runs `bibtex`/`biber` first when needed; saving a `.bib` forces this
        - one that runs for over 2 minutes is killed and counts as failed
        - a running one counts as compiling and no second one starts; if
            the user typed meanwhile, its result is stale and
            it runs again after the next compile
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
