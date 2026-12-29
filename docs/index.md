# Docs index
(authored by agents unless marked 🧑)

for users
- [README.md](../README.md): what ltxp is, quick start
- [SETUP.md](../SETUP.md): setup from zero, with TeX Live, collaboration and
    moving from Overleaf
- [reference.md](reference.md): how the main file is found,
    editor commands and options, viewer keys, environment variables, limits,
    build from source
- [resource_usage.md](../resource_usage.md): CPU, memory and disk that
    a preview costs

for developers
- [ubiquitous-language.md](ubiquitous-language.md): terms, read first
- [engine.md](engine.md): how edits recompile fast: saved TeX processes, with
    [engine/processes.md](engine/processes.md) and
    [engine/reruns.md](engine/reruns.md)
- [sync.md](sync.md): exact jumps between source and PDF, both ways
- [viewer.md](viewer.md): browser viewer
- [sandbox.md](sandbox.md): lock for folders shared through TeamTypeV
- [editors.md](editors.md): past problems of the editor plugins
- [development.md](development.md): tests, CI, release, uninstall, formatting

code
- `ltxp/`: server binary; `ltxp_core/`: pure logic, native and WASM
- `ltxpfork/`: LuaTeX module that forks TeX; `engine/driver.lua`:
    runs inside TeX
- `viewer/`: browser page; `editors/{nvim,vscode,emacs}/`: plugins
