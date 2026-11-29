// 🧑 "Can we resolve hyperlinks in the viewer? a popup preview of linked-to place like Sioyek does may also be nice"
/** PDF links over each page: internal links (\ref, \cite, table of contents) jump within the
 * preview and show a popup of their target on hover; web links open in a new tab. */

const POPUP_W = 460;
const POPUP_H = 220;
const HOVER_MS = 250;
/** Grace period for moving the mouse from a link into its popup. */
const LEAVE_MS = 300;
let popup = null;
let hoverTimer = null;
let leaveTimer = null;

/** Where an internal link points: `{page, top}` (1-based page, PDF points from the page top),
 * or null. `dest` is a named or explicit destination. */
async function resolve(doc, dest) {
  const explicit = typeof dest === "string" ? await doc.getDestination(dest) : dest;
  if (!Array.isArray(explicit) || !explicit[0]) return null;
  const index = typeof explicit[0] === "object" ? await doc.getPageIndex(explicit[0]) : explicit[0];
  const page = await doc.getPage(index + 1);
  // XYZ, FitH and FitBH carry the target's top in PDF coordinates (origin at the bottom);
  // other kinds point at the whole page
  const kind = explicit[1]?.name;
  const top = kind === "XYZ" ? explicit[3] : kind === "FitH" || kind === "FitBH" ? explicit[2] : null;
  return { page: index + 1, top: top == null ? 0 : Math.max(0, page.view[3] - top) };
}

function hidePopup() {
  clearTimeout(hoverTimer);
  clearTimeout(leaveTimer);
  popup?.remove();
  popup = null;
}

function hideSoon() {
  clearTimeout(hoverTimer);
  clearTimeout(leaveTimer);
  leaveTimer = setTimeout(hidePopup, LEAVE_MS);
}

// 🧑 "Table labels are beneath tables. Not above. As a result, we may need to ... enable that to be scrollable."
/** Shows the whole target page in a scrollable popup near the mouse, scrolled so the target
 * sits a third of the way down: a table above its caption (the link target) is a scroll up. */
async function showPopup(doc, target, ev) {
  hidePopup();
  const page = await doc.getPage(target.page);
  const scale = POPUP_W / (page.view[2] - page.view[0]);
  const vp = page.getViewport({ scale });
  const dpr = devicePixelRatio || 1;
  const canvas = document.createElement("canvas");
  canvas.width = Math.round(vp.width * dpr);
  canvas.height = Math.round(vp.height * dpr);
  canvas.style.width = `${vp.width}px`;
  canvas.style.height = `${vp.height}px`;
  await page.render({ canvasContext: canvas.getContext("2d"), viewport: vp, transform: [dpr, 0, 0, dpr, 0, 0] }).promise;
  popup = document.createElement("div");
  popup.className = "linkPopup";
  popup.append(canvas);
  const x = Math.min(ev.clientX + 12, innerWidth - POPUP_W - 16);
  const y = ev.clientY + 16 + POPUP_H < innerHeight ? ev.clientY + 16 : ev.clientY - POPUP_H - 16;
  Object.assign(popup.style, { left: `${Math.max(4, x)}px`, top: `${Math.max(4, y)}px`, width: `${POPUP_W}px`, height: `${POPUP_H}px` });
  popup.addEventListener("mouseenter", () => clearTimeout(leaveTimer));
  popup.addEventListener("mouseleave", hideSoon);
  document.body.append(popup);
  // 🧑 "For the table, maybe we should intelligently, look upwards instead."
  // A caption below its float (tables, figures): the link lands on the caption, so show what
  // is above it; otherwise show the target near the top.
  const above = await isCaption(page, target.top).catch(() => false);
  popup.scrollTop = target.top * scale - (above ? POPUP_H * 0.85 : POPUP_H / 3);
}

/** Whether the text starting just below `top` (PDF points from the page top) is a float
 * caption, e.g. "Table 3:" or "Figure 2.". */
async function isCaption(page, top) {
  const height = page.view[3];
  const items = (await page.getTextContent()).items.filter((it) => it.str?.trim());
  // text items' transform[5] is their baseline's height above the page bottom
  const below = items
    .map((it) => ({ it, y: height - it.transform[5] }))
    .filter(({ y }) => y >= top - 2 && y <= top + 40)
    .sort((a, b) => a.y - b.y || a.it.transform[4] - b.it.transform[4]);
  const line = below.filter(({ y }) => Math.abs(y - (below[0]?.y ?? 0)) < 3).map(({ it }) => it.str).join(" ");
  return /^\s*(Table|Figure|Fig\.|Listing|Algorithm)\s*[A-Z]?\d/.test(line);
}

/** Builds the link layer for a rendered page at viewport `vp`. `currentDoc()` gives the PDF
 * now backing the page: a page can outlive the PDF it was drawn from (an unchanged page is
 * not redrawn), so link targets are looked up when used. `jump(target)` scrolls the preview
 * to `{page, top}`. */
export async function linkLayer(currentDoc, page, vp, jump) {
  const layer = document.createElement("div");
  layer.className = "linkLayer";
  for (const a of await page.getAnnotations()) {
    if (a.subtype !== "Link" || (!a.dest && !a.url)) continue;
    const [x1, y1, x2, y2] = vp.convertToViewportRectangle(a.rect);
    const el = document.createElement("a");
    Object.assign(el.style, { left: `${Math.min(x1, x2)}px`, top: `${Math.min(y1, y2)}px`, width: `${Math.abs(x2 - x1)}px`, height: `${Math.abs(y2 - y1)}px` });
    if (a.url) {
      el.href = a.url;
      el.target = "_blank";
      el.rel = "noopener noreferrer";
      el.title = a.url;
      el.addEventListener("click", (e) => e.stopPropagation());
    } else {
      const target = () => {
        const doc = currentDoc();
        return doc ? resolve(doc, a.dest).then((t) => t && { ...t, doc }).catch(() => null) : Promise.resolve(null);
      };
      el.href = "#";
      el.addEventListener("click", async (e) => {
        e.preventDefault();
        e.stopPropagation();
        hidePopup();
        const t = await target();
        if (t) jump(t);
      });
      el.addEventListener("mouseenter", (e) => {
        clearTimeout(hoverTimer);
        hoverTimer = setTimeout(async () => {
          const t = await target();
          if (t) showPopup(t.doc, t, e).catch(() => {});
        }, HOVER_MS);
      });
      el.addEventListener("mouseleave", hideSoon);
    }
    layer.append(el);
  }
  return layer;
}
