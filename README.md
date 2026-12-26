# ltxp: instant LaTeX preview
(authored by agents unless marked 🧑)

Type in your editor and the PDF in your browser updates about 0.2–0.5 s later, even in long documents. Click the preview and the editor cursor lands on the exact character you clicked. Move the cursor and the preview marks the exact spot.

**New here? Follow [SETUP.md](SETUP.md)**: TeX Live, ltxp, your editor, final PDFs, moving from Overleaf, and real-time collaboration with [TeamTypeV](https://github.com/SichangHe/TeamTypeV). You can also point an AI agent at it: `https://raw.githubusercontent.com/SichangHe/latex_live_preview/main/SETUP.md`.

ltxp is a language server written in Rust. Each edit recompiles only from the edited page onward, by resuming a saved copy of the LuaLaTeX process. See `docs/index.md`.

## Install

You need Linux or macOS, and TeX Live (MacTeX on macOS) with `lualatex` and `synctex`.

```sh
curl -fsSL https://raw.githubusercontent.com/SichangHe/latex_live_preview/main/install.sh | sh
```

This installs `ltxp` into `~/.local/bin`. In a terminal, the installer then asks which editors to set up: Neovim, Emacs (29+), VS Code, or VSCodium. To choose directly, replace `sh` with `sh -s -- --editor nvim` (or `emacs`, `code`, `codium`); repeat `--editor` for several, or pass `--no-editor`. Add `--dir DIR` to install elsewhere, or `--release TAG` for another release.

To remove everything the installer set up (the binary, plugin files, the lazy.nvim spec, the Emacs loader line and the VS Code extension), run `ltxp uninstall`. It lists what it will remove and asks first; `--yes` skips the question.

To build from source, install Git, `curl` and current stable Rust with rustup, then run

```sh
git clone https://github.com/SichangHe/latex_live_preview.git
cd latex_live_preview
rustup target add wasm32-unknown-unknown
cargo build --release   # target/release/ltxp and the LuaTeX module libltxpfork.so/.dylib
```

## Use

Nothing starts when you open a file. In a `.tex` file, start the preview explicitly; it opens in your browser. ltxp finds the main file from `\documentclass`, a `% !TEX root = ../paper/main.tex` comment (path relative to the open file), or else by searching up to the git root for a file with `\documentclass` that `\input`s the open file. Relative paths (`\input{../sections/x}`, images, `\bibliography{../refs}`) resolve from the main file's folder, as with latexmk. If LaTeX fails, the error shows at the top of the preview and in the editor.

- Neovim (0.9.5+): `:LtxpPreview` starts it (again: reopens the browser), `:LtxpStop` stops it, `:LtxpLog` opens the latest LaTeX log, `:LtxpSync [on|off]` toggles the preview following the cursor. The installer looks for a lazy.nvim `import = "..."` spec. If it finds none, add the entry it prints to your plugin list. Options: `opts = { cmd = { "/path/to/ltxp" }, cursor_delay_ms = 100 }`.
- Emacs (29+, built-in Eglot): `M-x ltxp-preview`, `M-x ltxp-stop`, `M-x ltxp-log`, `M-x ltxp-toggle-sync`. The installer adds a loader to your init file; by hand, `(load "/path/to/ltxp.el")` then `(ltxp-setup)`.
- VS Code / VSCodium: the commands "ltxp: Open preview", "ltxp: Stop preview", "ltxp: Open LaTeX log" and "ltxp: Toggle preview following the cursor". Settings are `ltxp.path` and `ltxp.cursorDelayMs`. If the Command Palette shows no ltxp commands, the folder is in Restricted Mode: run "Workspaces: Manage Workspace Trust" and trust it, if you do, since LaTeX can run programs.
- Other editors: run `ltxp` as a language server for LaTeX. Forward search is the command `ltxp.forwardSearch` with arguments `[uri, position]`, or the notification `ltxp/cursor`.
- No editor: `ltxp main.tex` (or any `.tex` file of the paper) previews the paper and recompiles whenever files change on disk, like `latexmk -pvc`. Clicks print `file:line:column`.

Changes on disk are picked up in every mode, including `\input` files, images, `.bib` files and packages in the project folder. In the editor, open files update on every keystroke, without saving.

Viewer keys: `+`, `-` and `0` zoom.

## Environment

- `LTXP_PORT`: viewer port (default: random)
- `LTXP_SANDBOX`, `LTXP_SANDBOX_READ`, `LTXP_SANDBOX_WRITE`: see `docs/sandbox.md`
- `LTXP_MAX_SNAPS`: saved process copies to keep (default 400, about 5 MB of RAM each). Build files also use shared memory under `/dev/shm` when available.

## Limits

- VS Code and Emacs preview one paper at a time per window or project; opening the preview in a file of another paper asks whether to switch (v0.0.13 and older show the first paper without asking). Neovim previews several.
- LuaLaTeX only. Templates that use pdfTeX-only primitives show the same errors as running `lualatex` on them yourself.
- `--shell-escape` is always on, so only open documents you trust. In a folder shared through TeamTypeV, LaTeX runs locked in (Linux 6.7 or later); elsewhere such a folder does not compile unless you set `LTXP_SANDBOX=off`. See `docs/sandbox.md`.
- Clicks inside math land at the start of the source line.

## License

[Universal Permissive License 1.0](LICENSE)
