# Source ↔ preview sync
(authored by agents unless marked 🧑)

problem: SyncTeX maps PDF points to source lines only (column is always -1),
and its line is sometimes a neighbor

approach: SyncTeX for the rough spot, then letter matching for
the exact character
- one implementation in `ltxp_core/src/text.rs`, used natively by
    the server and as WASM by the viewer (`viewer/core.js`)
    - `best_split` is Verus-verified: returns a position with
        the highest score, nearest `prefer` among equals
    - `letters(text, tex)`: lowercase letters/digits only, NFKD (ligatures,
        accents), with index map
        - `tex`: skip control-sequence names and `%` comments
        - so hyphenation, spacing, ligatures, `\emph{...}`
            braces do not matter
    - `bestSplit(hay, before, after, prefer)`:
        position maximizing matched suffix of `before` + prefix of `after`;
        ties → nearest `prefer`

inverse (click → editor), `sync.rs` `inverse`
- viewer sends page, PDF point, and
    40 letters before/after the clicked caret (`caretPositionFromPoint` in
    the pdf.js text layer)
- `synctex edit` → file, line
- match in ±6 lines; if < 80% of context letters match, match the whole file
- editor jumps via LSP `window/showDocument` with a selection

forward (cursor → viewer), `forward`
- `synctex view` → page and box;
    server adds 40 source letters around the cursor
- viewer matches them against that page's text layer,
    preferring spans overlapping the box
- draws a blinking caret; falls back to highlighting the box
- triggered by the `ltxp/cursor` notification (Neovim plugin, on cursor move)
    or command `ltxp.forwardSearch`

limits
- text without letters (pure symbols, figures) maps to the SyncTeX line start
- math: rendered glyphs often do not match source letters; then
    the nearest text or the line
- uses the PDF that was clicked; if its dir was GC'd, the latest done PDF

confidence
- a match needs ≥ `MIN_MATCH` (12) agreeing letters;
    weaker matches were chance hits on common words and
    made the marker jump around
    - clicks also accept 5 to 11 letters right at the spot, if
        no other place in the ±6 lines matches as well:
        a short paragraph before a heading or an `\input`
        - it beats a longer match some letters away in another file, but
            only in the file SyncTeX names for the click itself
        - in the same file it must lie next to that longer match; else
            the word is one LaTeX printed, e.g.
            "Theorem 3", and also occurs nearby
- forward: SyncTeX's records (often many, scattered, sometimes on
    the wrong page) only order the search: their pages ±1 first, then
    all pages; pdf.js text per page is cached
    - no confident match: highlight SyncTeX's first box instead of guessing
- cursor right after a text (a space or line end follows):
    only the letters before it are matched, and the mark goes after the last of
    them and its punctuation; otherwise the end of
    a paragraph would be marked at the start of the next
- source letters skip arguments that are not printed:
    `\cite`/`\ref`-like keys, `\label`, `\begin`/`\end`, paths
- a marker is placed again after its page redraws (edits trigger redraws)
- tests: `LTXP_E2E_UNIQUE=1 LTXP_E2E_ROOT=DIR node test/e2e.mjs FILE`
    runs click/cursor checks on a real paper, using words unique in
    its source and PDF

nothing matches at the spot (🧑 "if you cannot find where a thing is,
you look forward and backward to find things you can indeed map back")
- math, symbols and figures render glyphs whose letters differ from
    the source's
- `anchored_split` (`ltxp_core/src/text.rs`): if the exact match is too weak,
    skip letters off the end of `before` or the start of `after` (fewest first,
    up to 60) until that side alone matches ≥ 12 letters within ~3 lines
    (250 letters) of where SyncTeX points; the spot is then the end of
    the text before, or the start of the text after
- context is 80 letters each side, so enough remains after skipping a formula
- clicks between glyphs (gaps around formulas) use the nearest text span on
    the same line
- `test/math`, `LTXP_E2E_MATH=1 node test/e2e.mjs test/math/main.tex`:
    cursor in a formula → caret within or next to it 28/30 (was 19/30,
    plus 11 SyncTeX-box fallbacks); click on a formula → editor lands in
    it 29/30

macros (🧑 "Is it also possible that you can resolve macros?
Or just ignore them")
- `collect_macros`:
    argument-free `\newcommand`/`\renewcommand`/`\providecommand`/`\def`
    text macros from all project inputs, refreshed on each done PDF;
    a use counts as its expansion's letters (nested up to 8 deep)
- macros with arguments, or undefined ones: name ignored, arguments kept;
    what still mismatches falls to the anchoring above

wrong file from SyncTeX: at boundaries between macro arguments (e.g.
`\shagentdel{...}\shagentadd{...}`) SyncTeX can name an unrelated file;
clicks also query points 30 and 80 pt to each side on the same line, and
keep the candidate (file, line) whose source best matches the clicked letters

SyncTeX into the TeX distribution: on some documents (e.g.
ones loading TikZ fadings) SyncTeX maps whole pages to package code such as
`pgflibraryfadings.code.tex`, even in a plain lualatex build.
Clicks ignore answers in distribution files (`is_system_file`) and, if
no project file is left, search the clicked letters across the project inputs;
cursor sync without a SyncTeX record lets the viewer search all pages by
letters.
