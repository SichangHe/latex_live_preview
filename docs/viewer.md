# Viewer
(authored by agents unless marked 🧑)

`viewer/viewer.js` + `index.html` + `core.js` + `core.wasm` (`ltxp_core` built for wasm32 by `ltxp/build.rs`), embedded in the binary with pdf.js and served by `ltxp/src/http.rs` on `127.0.0.1` (`LTXP_PORT`, default random)
- pdf.js is fetched at build time by `ltxp/build.rs` (pinned version), or taken from `LTXP_PDFJS_DIR`
- requests whose `Host` is not `127.0.0.1:PORT`/`localhost:PORT` are refused
- server events over SSE `/events`: `pdf` (gen, kind, url, firstChanged) and `reveal`
- clicks go to `POST /click`

composition
- keeps the newest `done` and the newest `partial` PDF
- page i shows the partial if it is newer and has page i, else the done PDF
- so pages beyond a partial keep showing the previous done PDF until this gen finishes

rendering
- one shared `PDFWorker`: a worker per document costs ~80 ms to start
- a page is dirty when a new PDF of another gen covers it at or after `firstChanged`
- only dirty pages near the viewport render, the most central first; canvas swapped in when done
- `+`/`-`/`0`: zoom relative to fit-width

redraw bookkeeping (`ltxp_core/src/viewer.rs`, via WASM)
- records (generation, first changed page) of every PDF message, whether or not that PDF is ever used
- a drawn page needs a redraw iff some generation between the one it shows and its source changed a page at or before it (`differs`, Verus-verified against that definition)
    - exact whatever order PDFs finish loading in; the old JS kept only the newest message's first changed page and left pages stale when an older PDF finished loading after a newer one
