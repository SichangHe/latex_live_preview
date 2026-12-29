# Viewer
(authored by agents unless marked 🧑)

`viewer/viewer.js` + `index.html` + `core.js` + `core.wasm` (`ltxp_core`
built for wasm32 by `ltxp/build.rs`), embedded in the binary with pdf.js and
served by `ltxp/src/http.rs` on `127.0.0.1` (`LTXP_PORT`, default random)
- pdf.js is fetched at build time by `ltxp/build.rs` (pinned version), or
    taken from `LTXP_PDFJS_DIR`
- requests whose `Host` is not `127.0.0.1:PORT`/`localhost:PORT` are refused
- server events over SSE `/events`: `pdf` (gen, kind, url, firstChanged) and
    `reveal`
- clicks go to `POST /click`

composition
- keeps the newest `done` PDF and the newer `partial` ones that
    have pages no newer one has
- page i shows the newest PDF that has it
    - so it never goes back to older text: a partial of
        the next edit may not reach page i yet.
        Before, only the newest partial was kept, and when
        2 people typed at once,
        new words vanished until a later PDF brought them back
- so
    pages beyond a partial keep showing the previous done PDF until this gen
    finishes

rendering
- one shared `PDFWorker`: a worker per document costs ~80 ms to start
- a page is dirty when a new PDF of another gen covers it at or
    after `firstChanged`
- only dirty pages near the viewport render, the most central first;
    canvas swapped in when done
- `+`/`-`/`0`: zoom relative to fit-width

redraw bookkeeping (`ltxp_core/src/viewer.rs`, via WASM)
- records (generation, first changed page) of every PDF message, whether or
    not that PDF is ever used
- a drawn page needs a redraw iff some generation between the one it shows
    and its source changed a page at or before it (`differs`,
    Verus-verified against that definition)
    - exact whatever order PDFs finish loading in;
        the old JS kept only the newest message's first changed page and
        left pages stale when an older PDF finished loading after a newer one

links (`viewer/links.js`; 🧑 "Can we resolve hyperlinks in the viewer?
a popup preview of linked-to place like Sioyek does may also be nice")
- each drawn page gets a link layer from pdf.js annotations (hyperref links):
    internal links jump within the preview and flash the target;
    hovering one 250 ms shows a popup rendering of the target's region;
    web links open in a new tab
- targets are resolved against the PDF currently backing the page, since
    an unchanged page outlives the PDF it was drawn from
- clicks on links do not jump the editor
- test: `node test/links.mjs`

clicks map through the page's current source PDF when the page needs no redraw,
since the PDF it was drawn from may be cleaned up already
(run dirs are GC'd after ~10 s)

history (🧑 "We need a way to skip backwards, in the PDF.")
- link jumps and cursor-sync scrolls of more than
    a screen record the place left, as (page, fraction of the page); back:
    Alt+Left, Backspace, `[`, mouse back button; forward: Alt+Right, `]`,
    mouse forward button

link popups show the whole target page, scrollable; when
the target line is a float caption ("Table 3", "Figure 2."),
it is placed near the popup's bottom so the float above it shows (🧑
"For the table, maybe we should intelligently, look upwards instead.")

opening at the cursor: the server keeps the last `ltxp/cursor` and
reveals it when a viewer connects and on the first done PDF;
the editor plugins send the cursor when the preview starts;
the viewer replays a reveal that arrived before its first PDF loaded

while typing, the PDF lacks the newest words, so their spot cannot be found yet
- the server marks such a reveal `stale` and repeats it, with the same `id`,
    with the first complete PDF that has the edit, as
    a partial one may end before it
- the viewer moves for a stale reveal only if at least half of
    the context matches; else the view stays.
    Before, a few typed words that also occur elsewhere, or
    a wrong SyncTeX record, moved the view away
- test: `node test/typing_view.mjs`

status in the corner: follows the PDFs in use, not the last one loaded, since
loads finish out of order
- "stopped by an error": the `errors` message carries `stopped`,
    the generation that crashed or ended without a PDF; a newer one clears it
- a finished run with LaTeX errors says "up to date", beside the error box

PDFs are replaced at any moment: whatever awaits must expect it
- reading a page's text fails if its PDF was replaced meanwhile.
    Read it again from the new one: taken as "no match",
    it put the cursor's mark on another page
    - no automated test: reproduced only by making `pageContent`
        reject the first read of 1 page of each done PDF and
        replacing its entry in `docs`.
        That this caused the 2 marks seen after a typed space is likely,
        not proven
- a server message can overtake the PDF it is about, as PDFs load slowly:
    compare its `gen` with that of the loaded PDF
- a restarted server uses the same generation numbers and URLs again, so
    the page reloads on reconnecting
