/** Browser viewer: composes the newest partial PDF over the last complete one, renders only
 * visible pages that changed, and maps clicks/cursor to exact characters; see docs/viewer.md. */
import * as pdfjs from "/pdf.mjs";
import { clickContext, matchText, viewer } from "/core.js";
import { linkLayer } from "/links.js";

pdfjs.GlobalWorkerOptions.workerSrc = "/pdf.worker.mjs";
/** One worker for all documents; a worker per document costs ~80 ms to start. */
const worker = new pdfjs.PDFWorker();
/** Letters of context on each side of a click; long enough to skip past a formula. */
const CONTEXT_CHARS = 80;
/** Most letters to skip each way to anchor on matching text next to math (`ltxp/src/sync.rs`). */
const ANCHOR_SKIP = 60;
const pagesEl = document.getElementById("pages");
const statusEl = document.getElementById("status");
/** generation -> {gen, kind, url, doc} of the PDFs in use; which one shows each page, and which
 * pages need redrawing, is decided by `viewer` (ltxp_core). */
const docs = new Map();
/** 1-based page -> {el, url, size, zoom}: `url` is of the PDF it shows; index 0 unused */
const pages = [null];
let defaultSize = { w: 612, h: 792 };
/** `+`/`-` scale pages relative to fitting the window width; `0` resets. */
let userZoom = history.state?.userZoom ?? 1;
const zoom = () => userZoom * Math.min(2, (innerWidth - 24) / defaultSize.w);

/** Which loaded PDF shows page `i`. */
const sourceFor = (i) => docs.get(viewer.source(i)) ?? null;

const visible = new Set();
const observer = new IntersectionObserver((entries) => {
  for (const e of entries) {
    const i = Number(e.target.dataset.page);
    if (e.isIntersecting) visible.add(i);
    else visible.delete(i);
  }
  renderVisible();
}, { rootMargin: "100% 0px" });

function layout() {
  const n = viewer.nPages();
  while (pages.length - 1 < n) {
    const el = document.createElement("div");
    el.className = "page";
    el.dataset.page = pages.length;
    pages.push({ el, url: null, size: null });
    pagesEl.append(el);
    observer.observe(el);
  }
  while (pages.length - 1 > n) {
    const p = pages.pop();
    observer.unobserve(p.el);
    p.el.remove();
    visible.delete(pages.length);
  }
  const z = zoom();
  for (let i = 1; i < pages.length; i++) {
    const s = pages[i].size ?? defaultSize;
    Object.assign(pages[i].el.style, { width: `${s.w * z}px`, height: `${s.h * z}px` });
  }
}

/** Renders pages near the viewport that need it, the most central first, until none do. A
 * failed render (e.g. its PDF was replaced meanwhile) is retried in the next pass. */
let rendering = Promise.resolve();
function renderVisible() {
  rendering = rendering.then(async () => {
    const dist = (i) => Math.abs(pages[i].el.getBoundingClientRect().top + pages[i].el.offsetHeight / 2 - innerHeight / 2);
    for (let pass = 0; pass < 5; pass++) {
      const dirty = [...visible].filter((i) => pages[i] && viewer.needsRedraw(i));
      if (!dirty.length) break;
      for (const i of dirty.sort((a, b) => dist(a) - dist(b))) await renderPage(i).catch((e) => console.warn(e));
    }
  });
  return rendering;
}

async function renderPage(i) {
  const src = sourceFor(i);
  const p = pages[i];
  if (!src || !p || !viewer.needsRedraw(i)) return;
  const page = await src.doc.getPage(i);
  const z = zoom();
  const vp = page.getViewport({ scale: z });
  p.size = { w: vp.width / z, h: vp.height / z };
  const canvas = document.createElement("canvas");
  const dpr = devicePixelRatio || 1;
  canvas.width = Math.round(vp.width * dpr);
  canvas.height = Math.round(vp.height * dpr);
  await page.render({ canvasContext: canvas.getContext("2d"), viewport: vp, transform: [dpr, 0, 0, dpr, 0, 0] }).promise;
  const text = document.createElement("div");
  text.className = "textLayer";
  text.style.setProperty("--scale-factor", z);
  await new pdfjs.TextLayer({ textContentSource: await page.getTextContent(), container: text, viewport: vp }).render();
  Object.assign(p.el.style, { width: `${vp.width}px`, height: `${vp.height}px` });
  const links = await linkLayer(() => sourceFor(i)?.doc, page, vp, jumpTo).catch(() => document.createElement("div"));
  p.el.replaceChildren(canvas, text, links);
  // Redrawing removed the marker; place it again, since the text may have moved.
  if (lastReveal && markerPage === i) placeMarker();
  viewer.drawn(i, src.gen);
  p.url = src.url;
  p.zoom = z;
}

/** Loads can finish out of order, so this follows the PDFs in use, not the last one loaded. */
let stoppedGen = 0; // generation that ended without a complete PDF, or 0
function showStatus() {
  const done = docs.size > 0;
  const updating = [...docs.values()].some((d) => d.kind === "partial");
  const stopped = stoppedGen > 0 && stoppedGen >= Math.max(0, ...docs.keys());
  statusEl.textContent = stopped ? "stopped by an error" : updating ? "updating" : done ? "up to date" : "connected";
  statusEl.title = updating && !stopped ? "The pages after your edit are still being typeset" : "";
}

async function load(msg) {
  viewer.message(msg.gen, msg.firstChanged);
  const doc = await pdfjs.getDocument({ url: msg.url, isEvalSupported: false, worker }).promise.catch(() => null);
  if (!doc) return;
  if (!viewer.loaded(msg.kind, msg.gen, doc.numPages)) return doc.destroy();
  const unused = docs.has(msg.gen) ? [docs.get(msg.gen)] : [];
  docs.set(msg.gen, { gen: msg.gen, kind: msg.kind, url: msg.url, doc });
  for (const [gen, d] of docs) {
    if (viewer.uses(gen)) continue;
    docs.delete(gen);
    unused.push(d);
  }
  if (pages.length <= 1) {
    const vp = (await doc.getPage(1)).getViewport({ scale: 1 });
    defaultSize = { w: vp.width, h: vp.height };
  }
  layout();
  if (history.state?.position && (msg.kind === "done" || pages[history.state.position.page])) {
    goTo(history.state.position);
    history.replaceState(null, "");
  }
  if (lastReveal && (markerPage === null || scrollPending)) placeMarker();
  await renderVisible();
  for (const d of unused) d.doc.destroy();
  showStatus();
}

/** Places the preview has jumped away from, and back to (browser-style), as page-relative
 * positions so they survive relayouts: `{page, frac}` with `frac` the share of that page
 * above the window's top. */
const back = [];
const forward = [];
const MAX_HISTORY = 100;

function here() {
  const top = (i) => pages[i].el.getBoundingClientRect();
  for (let i = 1; i < pages.length; i++) {
    const r = top(i);
    if (r.bottom > 0) return { page: i, frac: Math.max(0, -r.top) / r.height };
  }
  return null;
}

function goTo(pos) {
  const p = pages[pos?.page];
  if (!p) return;
  const r = p.el.getBoundingClientRect();
  scrollBy({ top: r.top + pos.frac * r.height });
}

/** Records the current place before a jump (link, cursor sync) moves the preview far. */
function remember() {
  const pos = here();
  if (!pos) return;
  const last = back.at(-1);
  if (last && last.page === pos.page && Math.abs(last.frac - pos.frac) < 0.05) return;
  back.push(pos);
  if (back.length > MAX_HISTORY) back.shift();
  forward.length = 0;
}

function stepHistory(from, to) {
  const pos = from.pop();
  if (!pos) return;
  const cur = here();
  if (cur) to.push(cur);
  goTo(pos);
}

/** Scrolls the preview to `top` PDF points below the top of page `page`, flashing the spot. */
function jumpTo({ page, top }) {
  const p = pages[page];
  if (!p) return;
  remember();
  const z = p.zoom ?? zoom();
  const y = p.el.getBoundingClientRect().top + top * z;
  scrollBy({ top: y - 40 });
  const flash = document.createElement("div");
  flash.className = "marker box";
  Object.assign(flash.style, { left: "0px", top: `${top * z - 4}px`, width: "100%", height: "24px" });
  p.el.append(flash);
  setTimeout(() => flash.remove(), 1200);
}

/** Page text from the text layer, with each span's start offset. */
function pageText(el) {
  const spans = [...el.querySelectorAll(".textLayer span:not(:has(span))")];
  let text = "";
  const starts = [];
  for (const s of spans) {
    starts.push(text.length);
    text += s.textContent;
  }
  return { spans, starts, text };
}

function onClick(ev) {
  if (!getSelection().isCollapsed) return;
  const el = ev.target.closest(".page");
  if (!el) return;
  const i = Number(el.dataset.page);
  // A page not needing a redraw shows the same as its current source PDF, whose files the
  // server still has; the PDF it was drawn from may be cleaned up already.
  const url = viewer.needsRedraw(i) ? pages[i].url : sourceFor(i)?.url ?? pages[i].url;
  if (!url) return;
  const rect = el.getBoundingClientRect();
  const z = pages[i].zoom ?? zoom();
  let before = "";
  let after = "";
  const { spans, starts, text } = pageText(el);
  const caret = document.caretPositionFromPoint?.(ev.clientX, ev.clientY);
  const span = caret?.offsetNode?.parentElement?.closest(".textLayer span");
  let k = span && el.contains(span) ? spans.indexOf(span) : -1;
  let off = k >= 0 ? caret.offset : 0;
  // A spot that has no match of its own maps through the nearest text before or after it.
  // Between glyphs (gaps around formulas, figures): use the nearest text on the same line.
  if (k < 0) {
    let best = Infinity;
    spans.forEach((sp, j) => {
      const r = sp.getBoundingClientRect();
      if (ev.clientY < r.top - 2 || ev.clientY > r.bottom + 2) return;
      const d = ev.clientX < r.left ? r.left - ev.clientX : ev.clientX > r.right ? ev.clientX - r.right : 0;
      if (d < best) [best, k, off] = [d, j, ev.clientX < r.left ? 0 : sp.textContent.length];
    });
  }
  if (k >= 0) ({ before, after } = clickContext(text, starts[k] + off, CONTEXT_CHARS));
  fetch("/click", {
    method: "POST",
    body: JSON.stringify({ url, page: i, x: (ev.clientX - rect.left) / z, y: (ev.clientY - rect.top) / z, before, after }),
  });
}

/** Fewest matching letters to trust a match; weaker matches are chance (`ltxp_core::text`). */
const MIN_MATCH = 12;
/** Fraction of the context letters that must match in a PDF without the latest edit: words just
 * typed are not in it, and a few of them often occur elsewhere. */
const MIN_STALE_FIT = 0.5;
/** page key (`url#page`) -> promise of that page's text, from pdf.js text content */
const pageTextCache = new Map();

/** Text of page `i`, or null if it cannot be read. A PDF replaced while being read fails, so
 * this then reads its successor: else a chance match on another page would win. */
async function pageContent(i) {
  for (;;) {
    const src = sourceFor(i);
    if (!src) return null;
    const key = `${src.url}#${i}`;
    if (!pageTextCache.has(key)) {
      if (pageTextCache.size > 2000) pageTextCache.clear();
      const text = src.doc.getPage(i).then((pg) => pg.getTextContent()).then((tc) => tc.items.map((it) => it.str ?? "").join(""));
      pageTextCache.set(key, text.catch(() => null));
    }
    const text = await pageTextCache.get(key);
    if (text !== null || sourceFor(i) === src) return text;
  }
}

/** Best `{page, score}` for `before`|`after` among `list`; ties go to pages nearer `hint`s. */
async function bestPage(list, before, after, hints, maxSkip = 0) {
  const dist = (i) => Math.min(...hints.map((h) => Math.abs(h - i)));
  let best = { page: null, score: -1 };
  for (const i of list) {
    const text = await pageContent(i);
    if (text == null) continue;
    const { score } = matchText(text, before, after, 0, maxSkip);
    if (score > best.score || (score === best.score && dist(i) < dist(best.page))) best = { page: i, score };
  }
  return best;
}

/** Offset in `text` after the last letter before `at` and up to `nPunctuation` signs that follow
 * it; 0 if there is no letter. */
function endOfText(text, at, nPunctuation) {
  const last = /([\p{L}\p{N}]\p{M}*)[^\p{L}\p{N}]*$/u.exec(text.slice(0, at));
  if (!last) return 0;
  const stop = last.index + last[1].length;
  const signs = /^[^\p{L}\p{N}\s]*/u.exec(text.slice(stop, stop + nPunctuation))[0];
  return stop + signs.length;
}

let revealSeq = 0;
/** Last reveal request and the page its marker is on, to restore the marker after redraws. */
let lastReveal = null;
let markerPage = null;
/** `lastReveal` has not scrolled the view to its spot yet. */
let scrollPending = false;

function reveal(msg) {
  const found = !scrollPending && lastReveal?.id === msg.id;
  lastReveal = msg;
  // The user may have scrolled away since the spot was found.
  if (!found) scrollPending = true;
  return placeMarker();
}

/** Marks the exact character matching the source context. SyncTeX's `records` only hint where:
 * they can be off by lines or pages, so their pages and neighbors are searched first, then
 * all pages. Without a confident match, highlights SyncTeX's first box instead of guessing;
 * in a PDF without the latest edit (`stale`), leaves the view alone until a newer PDF. */
async function placeMarker() {
  const { page, box, records, before, end } = lastReveal;
  const doneGen = Math.max(0, ...[...docs.values()].filter((d) => d.kind === "done").map((d) => d.gen));
  // the message can overtake the PDF it is about
  const stale = lastReveal.stale || doneGen < lastReveal.gen;
  // after the end of a word or paragraph, what comes next may be far away: match what is before
  const atEnd = typeof end === "string" && before.length >= MIN_MATCH;
  const after = atEnd ? "" : lastReveal.after;
  // The first partial PDF may not reach the cursor. Retry until its marker is placed.
  if (pages.length <= 1) return;
  const seq = ++revealSeq;
  const recs = records?.length ? records : [{ page, box }];
  const nPages = pages.length - 1;
  const nLetters = before.length + after.length;
  const need = Math.max(Math.min(MIN_MATCH, nLetters), stale ? MIN_STALE_FIT * nLetters : 0);
  const hints = recs.map((r) => r.page);
  const near = [...new Set(hints.flatMap((h) => [h, h - 1, h + 1]))].filter((i) => i >= 1 && i <= nPages);
  let best = need ? await bestPage(near, before, after, hints) : { score: -1 };
  if (best.score < need && need) {
    const rest = [...Array(nPages).keys()].map((i) => i + 1).filter((i) => !near.includes(i));
    const far = await bestPage(rest, before, after, hints);
    if (far.score > best.score) best = far;
  }
  if (seq !== revealSeq) return;
  if (stale && markerPage !== null && !(best.score >= need && need)) return;
  const target = best.score >= need && need ? best.page : recs[0].page;
  const p = pages[target];
  if (!p) return;
  const rec = recs.find((r) => r.page === target);
  if (scrollPending && !p.el.querySelector(".textLayer")) p.el.scrollIntoView({ block: "start" });
  visible.add(target);
  await renderVisible();
  if (seq !== revealSeq) return;
  for (const m of document.querySelectorAll(".marker")) m.remove();
  const z = p.zoom ?? zoom();
  const pr = p.el.getBoundingClientRect();
  const marker = document.createElement("div");
  const { spans, starts, text } = pageText(p.el);
  let prefer = 0;
  if (rec) {
    const top = rec.box.y * z;
    const k = spans.findIndex((sp) => {
      const sr = sp.getBoundingClientRect();
      return sr.bottom - pr.top >= top && sr.top - pr.top <= top + Math.max(rec.box.h, 8) * z;
    });
    if (k >= 0) prefer = starts[k];
  }
  const m = need && text ? matchText(text, before, after, prefer, rec ? ANCHOR_SKIP : 0) : { score: -1 };
  if (m.score >= need && need) {
    // at an end, the mark goes to the right of the character before `stop`
    const stop = atEnd ? endOfText(text, m.pos, end.length) : 0;
    const g = stop ? stop - 1 : m.pos;
    const k = starts.findLastIndex((st) => st <= g);
    const range = document.createRange();
    const tn = spans[k].firstChild;
    range.setStart(tn, Math.min(g - starts[k], tn.length));
    if (stop) range.setEnd(tn, Math.min(stop - starts[k], tn.length));
    const cr = range.getClientRects()[0] ?? spans[k].getBoundingClientRect();
    marker.className = "marker caret";
    Object.assign(marker.style, { left: `${(stop ? cr.right : cr.left) - pr.left}px`, top: `${cr.top - pr.top}px`, height: `${cr.height}px` });
  } else {
    const b = recs[0].box;
    marker.className = "marker box";
    const px = { left: b.x * z, top: b.y * z, width: b.w * z, height: Math.max(b.h, 8) * z };
    Object.assign(marker.style, Object.fromEntries(Object.entries(px).map(([k, v]) => [k, `${v}px`])));
  }
  p.el.append(marker);
  markerPage = target;
  const mr = marker.getBoundingClientRect();
  const scroll = scrollPending;
  // a guess in a stale PDF is not the spot yet
  scrollPending = stale && m.score < need;
  if (scroll && (mr.top < 0 || mr.bottom > innerHeight)) {
    // a jump of more than a screen is worth returning from
    if (Math.abs(mr.top - innerHeight / 3) > innerHeight) remember();
    scrollBy({ top: mr.top - innerHeight / 3 });
  }
}

/** Shows the last finished run's LaTeX errors above the pages; hidden when there are none. */
function showErrors({ messages, noPdf, stopped }) {
  stoppedGen = stopped ?? 0;
  showStatus();
  const el = document.getElementById("errors");
  const head = noPdf ? "LaTeX produced no PDF." : "LaTeX reported errors; the preview may be incomplete.";
  el.textContent = messages.length || noPdf ? [head, ...messages].join("\n") : "";
  el.hidden = !el.textContent;
}

document.addEventListener("click", onClick);
// Back: Alt+Left, Backspace, `[` or the mouse's back button; forward: Alt+Right, `]` or the
// mouse's forward button.
addEventListener("keydown", (e) => {
  const isBack = (e.altKey && e.key === "ArrowLeft") || (!e.altKey && (e.key === "Backspace" || e.key === "["));
  const isFwd = (e.altKey && e.key === "ArrowRight") || (!e.altKey && e.key === "]");
  if (isBack || isFwd) {
    e.preventDefault();
    return isBack ? stepHistory(back, forward) : stepHistory(forward, back);
  }
});
addEventListener("mouseup", (e) => {
  if (e.button === 3 || e.button === 4) {
    e.preventDefault();
    e.button === 3 ? stepHistory(back, forward) : stepHistory(forward, back);
  }
});
addEventListener("keydown", (e) => {
  const z = { "+": userZoom * 1.2, "=": userZoom * 1.2, "-": userZoom / 1.2, 0: 1 }[e.key];
  if (z === undefined || e.ctrlKey || e.metaKey) return;
  userZoom = z;
  dispatchEvent(new Event("resize"));
});
addEventListener("resize", () => {
  viewer.invalidate();
  layout();
  renderVisible();
});
let run;
function onMessage(e) {
  const msg = JSON.parse(e.data);
  if (msg.type === "run") {
    // Another preview answers here now and counts its PDFs from 1; ours would hide them.
    if (run && run !== msg.id) reloadInPlace();
    run = msg.id;
  } else if (msg.type === "pdf") load(msg);
  else if (msg.type === "reveal") reveal(msg);
  else if (msg.type === "errors") showErrors(msg);
}

let es = null;
function reloadInPlace() {
  // Until it is gone, this page would load the new PDFs and use up the position saved for them.
  es.close();
  history.replaceState({ userZoom, position: here() }, "");
  location.reload();
}

let connectedOnce = false;
function connect() {
  es = new EventSource("/events");
  es.onmessage = onMessage;
  es.onopen = () => {
    // A restarted server reuses generation numbers and PDF URLs.
    if (connectedOnce) {
      return reloadInPlace();
    }
    connectedOnce = true;
    showStatus();
  };
  es.onerror = () => {
    statusEl.textContent = "disconnected";
    if (es.readyState === EventSource.CLOSED) setTimeout(connect, 3000);
  };
}
connect();
