# ltxp: instant LaTeX preview
(authored by agents unless marked 🧑)

Write LaTeX in your own editor and watch the PDF update in your browser as you type.

[![One-minute demo: the PDF follows the typing, a click in the PDF moves the editor's cursor, and two people write in one paper](https://github.com/SichangHe/latex_live_preview/releases/download/demo-videos/ltxp-teamtypev.gif)](https://github.com/SichangHe/latex_live_preview/releases/download/demo-videos/ltxp-teamtypev.mp4)

- **Fast**: the PDF usually updates within half a second, even in long documents.
- **Exact jumps**: click a word in the PDF and your editor's cursor lands on that character (inside math, it may be only close). Move the cursor and the PDF marks the spot.
- **Local**: your files stay on your computer, compiled by your own TeX Live.
- **Your editor**: Neovim, VS Code, VSCodium, Emacs, or any other: then the PDF updates when you save.

> **Only preview documents you trust.** A LaTeX document can run any program on your computer, as soon as it is previewed. In a folder shared live through TeamTypeV, LaTeX runs locked in on Linux 6.7 or later; on macOS and older Linux such a folder is not previewed unless you allow it ([details](docs/sandbox.md)).

## Quick start

You need Linux or macOS with [TeX Live](https://www.tug.org/texlive/) (MacTeX on macOS). No TeX Live yet? Follow [SETUP.md](SETUP.md) instead.

1. Install ltxp. It goes into `~/.local/bin`, and the installer asks which editors to set up:
    ```sh
    curl -fsSL https://raw.githubusercontent.com/SichangHe/latex_live_preview/main/install.sh | sh
    ```
    Do what it prints at the end: it may ask you to add a line to your shell or editor settings. Then restart your editor. Neovim must be 0.9.5 or newer, Emacs 29 or newer.
2. Open a `.tex` file and start the preview:
    - Neovim: `:LtxpPreview`
    - VS Code or VSCodium: the command "ltxp: Open preview"
    - Emacs: `M-x ltxp-preview`
    - any other editor: run `ltxp main.tex` in a terminal; the PDF updates when you save
3. Type. Your browser shows the PDF, and any LaTeX errors above it.

ltxp is for writing; it does not put a PDF in your folder. For the final one, run `latexmk -lualatex main.tex`.

To remove ltxp and everything its installer set up, run `ltxp uninstall`.

## Is it for you?

- It compiles with LuaLaTeX. Most templates work, but those that need pdfTeX show errors.
- Long documents and large templates use memory: about 0.4 GB for 120 pages of plain text, and 0.8 GB for a 6-page paper in the ACM template, for a moment 1.4 GB ([measurements](resource_usage.md)).
- It does not run on Windows, except inside WSL.

## Why it is fast

While LaTeX runs, ltxp keeps paused copies of it, about one per page. After an edit it continues from the last copy before your change instead of starting over.

## Learn more

- [SETUP.md](SETUP.md): setup from zero, moving from Overleaf, and writing together live with [TeamTypeV](https://github.com/SichangHe/TeamTypeV). To let an AI agent set it up, give it `https://raw.githubusercontent.com/SichangHe/latex_live_preview/main/SETUP.md`.
- [Reference](docs/reference.md): commands, options, limits, building from source
- [Docs index](docs/index.md): how it works inside, and how to test it
- [Report a problem](https://github.com/SichangHe/latex_live_preview/issues)

## License

[Universal Permissive License 1.0](LICENSE)
