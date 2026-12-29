# Editor plugins: past problems
(authored by agents unless marked 🧑)

- a server belongs to 1 paper, not to a folder: matching by
    folder prefix showed another paper. Attach per paper, ask before switching
- unsaved file: refuse at once.
    It has no path, so VS Code showed another paper, then waited forever
- Neovim 0.9 and 0.10 lack newer LSP functions: CI tests 0.9.5, not 0.10
- Emacs 29 has an older Eglot, with which clicks were ignored:
    CI tests 29 and 30
- lazy.nvim does not load plugins copied into Neovim's package folder:
    the installer writes a lazy.nvim spec
- VS Code in Restricted Mode shows no ltxp commands: trust the folder
- tests: `../test/regressions.mjs` cases `nvim*` and `namedPaper`,
    `../test/vscode/`, `../test/emacs/`; CI runs them on Linux only
