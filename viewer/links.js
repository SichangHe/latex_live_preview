// 🧑 "Can we resolve hyperlinks in the viewer? a popup preview of linked-to place like Sioyek does may also be nice"
/** PDF links over each page: internal links (\ref, \cite, table of contents) jump within the
 * preview and show a popup of their target on hover; web links open in a new tab. */

const POPUP_W = 460;
const POPUP_H = 200;
const HOVER_MS = 250;
let popup = null;
let hoverTimer = null;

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
  popup?.remove();
  popup = null;
}

/** Shows the region of `target` around its top in a popup near the mouse. */
async function showPopup(doc, target, ev) {
  hidePopup();
  const page = await doc.getPage(target.page);
  const scale = POPUP_W / (page.view[2] - page.view[0]);
  const vp = page.getViewport({ scale });
  const dpr = devicePixelRatio || 1;
  const canvas = document.createElement("canvas");
  canvas.width = Math.round(POPUP_W * dpr);
  canvas.height = Math.round(POPUP_H * dpr);
  const lift = Math.max(0, target.top * scale - 20);
  await page.render({ canvasContext: canvas.getContext("2d"), viewport: vp, transform: [dpr, 0, 0, dpr, 0, -lift * dpr] }).promise;
  popup = document.createElement("div");
  popup.className = "linkPopup";
  popup.append(canvas);
  const x = Math.min(ev.clientX + 12, innerWidth - POPUP_W - 16);
  const y = ev.clientY + 16 + POPUP_H < innerHeight ? ev.clientY + 16 : ev.clientY - POPUP_H - 16;
  Object.assign(popup.style, { left: `${Math.max(4, x)}px`, top: `${Math.max(4, y)}px`, width: `${POPUP_W}px`, height: `${POPUP_H}px` });
  canvas.style.width = `${POPUP_W}px`;
  canvas.style.height = `${POPUP_H}px`;
  document.body.append(popup);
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
      el.addEventListener("mouseleave", hidePopup);
    }
    layer.append(el);
  }
  return layer;
}
