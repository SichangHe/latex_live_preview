# Reference
(authored by agents unless marked 🧑)

Everyday use is in [SETUP.md](../SETUP.md). This page has the details.

## Which file is compiled

In this order:
1. the file named in a comment `% !TEX root = ../paper/main.tex`, relative to
    the open file
1. the open file, if it has `\documentclass` or `\begin{document}`, or
    `\input`s a file with `\documentclass`
1. a `.tex` file with `\documentclass` that refers to the open file,
    searched for up to the git root, at most 4 folders up

Relative paths (`\input{../sections/x}`, images, `\bibliography{../refs}`)
start from the main file's folder, as with latexmk.

## What updates the preview

- Files open in the editor: every keystroke, without saving.
- Other project files: when they change on disk.
    This covers TeX files and packages, `.bib` files, images, `.csv`, `.lua`
    and `.tikz`.
- Not watched: other types, such as a `.py` or `.dat` file that
    the paper reads. Edit a `.tex` file to refresh.
- In very large or deep projects (over 512 folders, or more than
    4 levels down), files that the paper has not read yet may be missed.

## Editors

**Neovim** (0.9.5+)
- `:LtxpPreview` starts the preview, or reopens the browser; `:LtxpStop`
    stops it
- `:LtxpLog` opens the latest LaTeX log
- `:LtxpSync [on|off]` sets whether the preview follows the cursor
- Options: `opts = { cmd = { "/path/to/ltxp" }, cursor_delay_ms = 100 }`
- The installer looks for a lazy.nvim `import = "..."` spec.
    If it finds none, add the entry it prints to your plugin list.

**Emacs** (29+, with the built-in Eglot)
- `M-x ltxp-preview`, `M-x ltxp-stop`, `M-x ltxp-log`, `M-x ltxp-toggle-sync`
- The installer adds a loader to your init file.
    By hand: `(load "/path/to/ltxp.el")`, then `(ltxp-setup)`.

**VS Code and VSCodium**
- Commands: "ltxp: Open preview", "ltxp: Stop preview", "ltxp:
    Open LaTeX log", "ltxp: Show cursor position in preview", "ltxp:
    Toggle preview following the cursor"
- Settings: `ltxp.path`, `ltxp.cursorDelayMs`
- No ltxp commands in the Command Palette?
    The folder is in Restricted Mode. If you trust it, run "Workspaces:
    Manage Workspace Trust"; LaTeX can run programs.

**Other editors**: run `ltxp` as a language server for LaTeX.
To show the cursor's place in the PDF, send the command `ltxp.forwardSearch`
with arguments `[uri, position]`, or the notification `ltxp/cursor`.

**No editor**: `ltxp main.tex`, or any `.tex` file of the paper,
recompiles when files change on disk, like `latexmk -pvc`.
Clicks print `file:line:column`.

## Viewer

The top right corner says "updating" while
the pages after your edit are still being typeset, then "up to date", or
"stopped by an error" if LaTeX gave no complete PDF.

- `+`, `-`, `0`: zoom
- Alt+Left, Backspace, `[` or the mouse's back button: back to where
    you were before a jump
- Alt+Right, `]` or the mouse's forward button: forward

## Environment variables

- `LTXP_PORT`: port of the preview (default: random)
- `LTXP_SANDBOX`, `LTXP_SANDBOX_READ`, `LTXP_SANDBOX_WRITE`:
    see [sandbox.md](sandbox.md)
- `LTXP_MAX_SNAPS`: saved LaTeX processes to keep (default 400, about 4 MB of
    memory each for plain text, 50 MB with the ACM template).
    Fewer saves memory but makes some edits slower.

## Limits

- LuaLaTeX only.
    Templates that need pdfTeX show the same errors as when you run `lualatex`
    on them.
- `--shell-escape` is always on, so a document can run any program as you.
- VS Code and Emacs preview one paper at a time per window or project, and
    ask before switching to another. Neovim previews several.
- A click inside math often lands on the exact symbol, but
    may land beside it or at the start of the line.

## Installer options

Put them after `sh -s --`:
- `--editor NAME`: `nvim`, `emacs`, `code` or `codium`; repeat it for
    several. `--no-editor`: none
- `--dir DIR`: install elsewhere than `~/.local/bin`
- `--release TAG`: install another release

`ltxp uninstall` lists everything the installer set up and
removes it after asking; `--yes` skips the question.

## Build from source

You need Git, `curl` and current stable Rust with rustup.

```sh
git clone https://github.com/SichangHe/latex_live_preview.git
cd latex_live_preview
rustup target add wasm32-unknown-unknown
cargo build --release   # target/release/ltxp and libltxpfork.so (.dylib on macOS)
```
