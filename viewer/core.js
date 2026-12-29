/** Loads `ltxp_core` compiled to WASM (`/core.wasm`): the viewer's page bookkeeping and the
 * letter matching shared with the server. See ltxp_core/src/wasm.rs for the exports. */
const { instance } = await WebAssembly.instantiateStreaming(fetch("/core.wasm"), {});
const w = instance.exports;
const enc = new TextEncoder();
const dec = new TextDecoder();
const KIND = { done: 0, partial: 1 };

/** Copies `s` into WASM memory; returns [pointer, length, free]. */
function put(s) {
  const bytes = enc.encode(s);
  const p = w.alloc(bytes.length);
  new Uint8Array(w.memory.buffer, p, bytes.length).set(bytes);
  return [p, bytes.length, () => w.dealloc(p, bytes.length)];
}

export const viewer = {
  message: (gen, firstChanged) => w.v_message(gen, firstChanged),
  /** Whether to use PDF `gen` of `kind` (`done`|`partial`) with `nPages` pages. */
  loaded: (kind, gen, nPages) => w.v_loaded(KIND[kind], gen, nPages) === 1,
  nPages: () => w.v_n_pages(),
  /** Generation of the PDF that shows page `i`; -1 if none. */
  source: (i) => w.v_source(i),
  /** Whether PDF `gen` is still in use. */
  uses: (gen) => w.v_uses(gen) !== 0,
  needsRedraw: (i) => w.v_needs_redraw(i) === 1,
  drawn: (i, gen) => w.v_drawn(i, gen),
  invalidate: () => w.v_invalidate(),
};

/** Best spot in rendered `text` for source letters `before`|`after`, preferring UTF-16 offset
 * `prefer16`: `{pos, score}` with `pos` a UTF-16 offset into `text`. With `maxSkip`, a spot
 * whose own letters have no match (math) anchors on the nearest matching text up to that many
 * letters away. */
export function matchText(text, before, after, prefer16, maxSkip = 0) {
  const args = [put(text), put(before), put(after)];
  w.match_text(...args.flatMap(([p, n]) => [p, n]), prefer16, maxSkip);
  args.forEach(([, , free]) => free());
  return { pos: w.match_pos(), score: w.match_score() };
}

/** Up to `n` rendered letters before and after UTF-16 offset `at16` of `text`. */
export function clickContext(text, at16, n) {
  const [p, len, free] = put(text);
  w.click_context(p, len, at16, n);
  free();
  const [before, after] = dec.decode(new Uint8Array(w.memory.buffer, w.out_ptr(), w.out_len())).split("\0");
  return { before, after };
}
