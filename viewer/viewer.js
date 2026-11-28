/** Browser viewer: composes the newest partial PDF over the last complete one, renders only
 * visible pages that changed, and maps clicks/cursor to exact characters; see docs/viewer.md. */
import * as pdfjs from "/pdf.mjs";
import { bestSplit, letters } from "/match.js";

pdfjs.GlobalWorkerOptions.workerSrc = "/pdf.worker.mjs";
/** One worker for all documents; a worker per document costs ~80 ms to start. */
const worker = new pdfjs.PDFWorker();
const CONTEXT_CHARS = 40;
const pagesEl = document.getElementById("pages");
const statusEl = document.getElementById("status");
/** kind (`done`|`partial`) -> {gen, url, doc, nPages} */
const docs = {};
/** 1-based page -> {el, ver, shownVer, gen, url, size, zoom}: dirty while `ver !== shownVer`;
 * `gen`/`url` are of the PDF it shows; index 0 unused */
const pages = [null];
let defaultSize = { w: 612, h: 792 };
/** `+`/`-` scale pages relative to fitting the window width; `0` resets. */
let userZoom = 1;
const zoom = () => userZoom * Math.min(2, (innerWidth - 24) / defaultSize.w);

/** Which loaded PDF shows page `i`: the partial if it is newer and has the page. */
function sourceFor(i) {
  const { done, partial } = docs;
  if (partial && (!done || partial.gen > done.gen) && i <= partial.nPages) return partial;
  if (done && i <= done.nPages) return done;
  return partial && i <= partial.nPages ? partial : null;
}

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
  const n = Math.max(docs.done?.nPages ?? 0, docs.partial && (!docs.done || docs.partial.gen > docs.done.gen) ? docs.partial.nPages : 0);
  while (pages.length - 1 < n) {
    const el = document.createElement("div");
    el.className = "page";
    el.dataset.page = pages.length;
    pages.push({ el, ver: 1, shownVer: 0, gen: null, url: null, size: null });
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

/** Renders dirty pages near the viewport, the most central first. */
let rendering = Promise.resolve();
function renderVisible() {
  rendering = rendering.then(async () => {
    const dist = (i) => Math.abs(pages[i].el.getBoundingClientRect().top + pages[i].el.offsetHeight / 2 - innerHeight / 2);
    const dirty = [...visible].filter((i) => pages[i] && pages[i].ver !== pages[i].shownVer);
    for (const i of dirty.sort((a, b) => dist(a) - dist(b))) await renderPage(i).catch((e) => console.warn(e));
  });
  return rendering;
}

async function renderPage(i) {
  const src = sourceFor(i);
  const p = pages[i];
  if (!src || !p || p.ver === p.shownVer) return;
  const ver = p.ver;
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
  p.el.replaceChildren(canvas, text);
  // Redrawing removed the marker; place it again, since the text may have moved.
  if (lastReveal && markerPage === i) reveal(lastReveal, false);
  p.shownVer = ver;
  p.gen = src.gen;
  p.url = src.url;
  p.zoom = z;
}

/** Smallest `firstChanged` of PDFs that were dropped since the last one shown. */
let missedFirst = Infinity;

async function load(msg) {
  const doc = await pdfjs.getDocument({ url: msg.url, isEvalSupported: false, worker }).promise.catch(() => null);
  if (!doc) return;
  const cur = docs[msg.kind];
  if ((cur && cur.gen > msg.gen) || (msg.kind === "partial" && cur?.gen === msg.gen && cur.nPages > doc.numPages)) {
    missedFirst = Math.min(missedFirst, msg.firstChanged);
    return doc.destroy();
  }
  const first = Math.min(msg.firstChanged, missedFirst);
  missedFirst = Infinity;
  const old = docs[msg.kind];
  docs[msg.kind] = { gen: msg.gen, url: msg.url, doc, nPages: doc.numPages };
  if (pages.length <= 1) {
    const vp = (await doc.getPage(1)).getViewport({ scale: 1 });
    defaultSize = { w: vp.width, h: vp.height };
  }
  layout();
  for (let i = first; i <= doc.numPages && i < pages.length; i++) {
    if (pages[i].gen !== msg.gen && sourceFor(i)?.gen === msg.gen) pages[i].ver++;
  }
  await renderVisible();
  old?.doc.destroy();
  statusEl.textContent = `gen ${msg.gen} ${msg.kind}`;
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
  if (!pages[i].url) return;
  const rect = el.getBoundingClientRect();
  const z = pages[i].zoom ?? zoom();
  let before = "";
  let after = "";
  const caret = document.caretPositionFromPoint?.(ev.clientX, ev.clientY);
  const node = caret?.offsetNode;
  const span = node?.parentElement?.closest(".textLayer span");
  if (span && el.contains(span)) {
    const { spans, starts, text } = pageText(el);
    const k = spans.indexOf(span);
    if (k >= 0) {
      const g = starts[k] + caret.offset;
      before = letters(text.slice(0, g)).str.slice(-CONTEXT_CHARS);
      after = letters(text.slice(g)).str.slice(0, CONTEXT_CHARS);
    }
  }
  fetch("/click", {
    method: "POST",
    body: JSON.stringify({ url: pages[i].url, page: i, x: (ev.clientX - rect.left) / z, y: (ev.clientY - rect.top) / z, before, after }),
  });
}

/** Fewest matching letters to trust a match; weaker matches are chance (`ltxp/src/sync.rs`). */
const MIN_MATCH = 12;
/** page key (`url#page`) -> promise of that page's `letters`, from pdf.js text content */
const pageLettersCache = new Map();

function pageLetters(i) {
  const src = sourceFor(i);
  if (!src) return Promise.resolve(null);
  const key = `${src.url}#${i}`;
  if (!pageLettersCache.has(key)) {
    if (pageLettersCache.size > 2000) pageLettersCache.clear();
    const text = src.doc.getPage(i).then((pg) => pg.getTextContent()).then((tc) => letters(tc.items.map((it) => it.str ?? "").join("")));
    pageLettersCache.set(key, text.catch(() => null));
  }
  return pageLettersCache.get(key);
}

/** Best `{page, score}` for `before`|`after` among `list`; ties go to pages nearer `hint`s. */
async function bestPage(list, before, after, hints) {
  const dist = (i) => Math.min(...hints.map((h) => Math.abs(h - i)));
  let best = { page: null, score: -1 };
  for (const i of list) {
    const lt = await pageLetters(i);
    if (!lt) continue;
    const { score } = bestSplit(lt.str, before, after, 0);
    if (score > best.score || (score === best.score && dist(i) < dist(best.page))) best = { page: i, score };
  }
  return best;
}

let revealSeq = 0;
/** Last reveal request and the page its marker is on, to restore the marker after redraws. */
let lastReveal = null;
let markerPage = null;
/** Marks the exact character matching the source context. SyncTeX's `records` only hint where:
 * they can be off by lines or pages, so their pages and neighbors are searched first, then
 * all pages. Without a confident match, highlights SyncTeX's first box instead of guessing. */
async function reveal(msg, scroll = true) {
  const { page, box, records, before, after } = msg;
  const seq = ++revealSeq;
  lastReveal = msg;
  const recs = records?.length ? records : [{ page, box }];
  const nPages = pages.length - 1;
  const need = Math.min(MIN_MATCH, before.length + after.length);
  const hints = recs.map((r) => r.page);
  const near = [...new Set(hints.flatMap((h) => [h, h - 1, h + 1]))].filter((i) => i >= 1 && i <= nPages);
  let best = need ? await bestPage(near, before, after, hints) : { score: -1 };
  if (best.score < need && need) {
    const rest = [...Array(nPages).keys()].map((i) => i + 1).filter((i) => !near.includes(i));
    const far = await bestPage(rest, before, after, hints);
    if (far.score > best.score) best = far;
  }
  if (seq !== revealSeq) return;
  const target = best.score >= need && need ? best.page : recs[0].page;
  const p = pages[target];
  if (!p) return;
  const rec = recs.find((r) => r.page === target);
  if (scroll && !p.el.querySelector(".textLayer")) p.el.scrollIntoView({ block: "start" });
  visible.add(target);
  await renderVisible();
  if (seq !== revealSeq) return;
  for (const m of document.querySelectorAll(".marker")) m.remove();
  const z = p.zoom ?? zoom();
  const pr = p.el.getBoundingClientRect();
  const marker = document.createElement("div");
  const { spans, starts, text } = pageText(p.el);
  const lt = letters(text);
  let prefer = 0;
  if (rec) {
    const top = rec.box.y * z;
    const k = spans.findIndex((sp) => {
      const sr = sp.getBoundingClientRect();
      return sr.bottom - pr.top >= top && sr.top - pr.top <= top + Math.max(rec.box.h, 8) * z;
    });
    if (k >= 0) prefer = Math.max(0, lt.idx.findIndex((x) => x >= starts[k]));
  }
  const m = need && lt.str ? bestSplit(lt.str, before, after, prefer) : { score: -1 };
  if (m.score >= need && need) {
    const g = m.pos < lt.idx.length ? lt.idx[m.pos] : text.length;
    const k = starts.findLastIndex((st) => st <= g);
    const range = document.createRange();
    const tn = spans[k].firstChild;
    range.setStart(tn, Math.min(g - starts[k], tn.length));
    const cr = range.getClientRects()[0] ?? spans[k].getBoundingClientRect();
    marker.className = "marker caret";
    Object.assign(marker.style, { left: `${cr.left - pr.left}px`, top: `${cr.top - pr.top}px`, height: `${cr.height}px` });
  } else {
    const b = recs[0].box;
    marker.className = "marker box";
    const px = { left: b.x * z, top: b.y * z, width: b.w * z, height: Math.max(b.h, 8) * z };
    Object.assign(marker.style, Object.fromEntries(Object.entries(px).map(([k, v]) => [k, `${v}px`])));
  }
  p.el.append(marker);
  markerPage = target;
  const mr = marker.getBoundingClientRect();
  if (scroll && (mr.top < 0 || mr.bottom > innerHeight)) scrollBy({ top: mr.top - innerHeight / 3 });
}

/** Shows the last finished run's LaTeX errors above the pages; hidden when there are none. */
function showErrors({ messages, noPdf }) {
  const el = document.getElementById("errors");
  const head = noPdf ? "LaTeX produced no PDF." : "LaTeX reported errors; the preview may be incomplete.";
  el.textContent = messages.length || noPdf ? [head, ...messages].join("\n") : "";
  el.hidden = !el.textContent;
}

document.addEventListener("click", onClick);
addEventListener("keydown", (e) => {
  const z = { "+": userZoom * 1.2, "=": userZoom * 1.2, "-": userZoom / 1.2, 0: 1 }[e.key];
  if (z === undefined || e.ctrlKey || e.metaKey) return;
  userZoom = z;
  dispatchEvent(new Event("resize"));
});
addEventListener("resize", () => {
  for (const p of pages.slice(1)) p.ver++;
  layout();
  renderVisible();
});
const es = new EventSource("/events");
es.onopen = () => (statusEl.textContent = "connected");
es.onerror = () => (statusEl.textContent = "disconnected");
es.onmessage = (e) => {
  const msg = JSON.parse(e.data);
  if (msg.type === "pdf") load(msg);
  else if (msg.type === "reveal") reveal(msg);
  else if (msg.type === "errors") showErrors(msg);
};
