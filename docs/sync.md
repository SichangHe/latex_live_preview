# Source ↔ preview sync
(authored by agents unless marked 🧑)

problem: SyncTeX maps PDF points to source lines only (column is always -1), and its line is sometimes a neighbor

approach: SyncTeX for the rough spot, then letter matching for the exact character
- one implementation in `ltxp_core/src/text.rs`, used natively by the server and as WASM by the viewer (`viewer/core.js`)
    - `best_split` is Verus-verified: returns a position with the highest score, nearest `prefer` among equals
    - `letters(text, tex)`: lowercase letters/digits only, NFKD (ligatures, accents), with index map
        - `tex`: skip control-sequence names and `%` comments
        - so hyphenation, spacing, ligatures, `\emph{...}` braces do not matter
    - `bestSplit(hay, before, after, prefer)`: position maximizing matched suffix of `before` + prefix of `after`; ties → nearest `prefer`

inverse (click → editor), `sync.rs` `inverse`
- viewer sends page, PDF point, and 40 letters before/after the clicked caret (`caretPositionFromPoint` in the pdf.js text layer)
- `synctex edit` → file, line
- match in ±6 lines; if < 80% of context letters match, match the whole file
- editor jumps via LSP `window/showDocument` with a selection

forward (cursor → viewer), `forward`
- `synctex view` → page and box; server adds 40 source letters around the cursor
- viewer matches them against that page's text layer, preferring spans overlapping the box
- draws a blinking caret; falls back to highlighting the box
- triggered by the `ltxp/cursor` notification (Neovim plugin, on cursor move) or command `ltxp.forwardSearch`

limits
- text without letters (pure symbols, figures) maps to the SyncTeX line start
- math: rendered glyphs rarely match source letters; falls back to the line
- uses the PDF that was clicked; if its dir was GC'd, the latest done PDF

confidence (since v0.0.9)
- a match needs ≥ `MIN_MATCH` (12) agreeing letters; weaker matches were chance hits on common words and made the marker jump around
- forward: SyncTeX's records (often many, scattered, sometimes on the wrong page) only order the search: their pages ±1 first, then all pages; pdf.js text per page is cached
    - no confident match: highlight SyncTeX's first box instead of guessing
- source letters skip arguments that are not printed: `\cite`/`\ref`-like keys, `\label`, `\begin`/`\end`, paths
- a marker is placed again after its page redraws (edits trigger redraws)
- tests: `LTXP_E2E_UNIQUE=1 LTXP_E2E_ROOT=DIR node test/e2e.mjs FILE` runs click/cursor checks on a real paper, using words unique in its source and PDF
