//! C ABI for `viewer/viewer.js`: one `Viewer`, and letter matching on page text. Strings go
//! in as UTF-8 written into memory from `alloc`; numbers are `u32`.
use crate::sched::Kind;
use crate::text::{ANCHOR_DIST, MIN_MATCH, anchored_split, rendered_letters};
use crate::viewer::Viewer;
use std::cell::RefCell;

thread_local! {
    static VIEWER: RefCell<Viewer> = RefCell::new(Viewer::default());
    /// (UTF-16 offset of the matched spot, score) of the last `match_text` call
    static MATCH: RefCell<(u32, u32)> = const { RefCell::new((0, 0)) };
}

#[unsafe(no_mangle)]
pub extern "C" fn alloc(n: u32) -> *mut u8 {
    let mut v = Vec::<u8>::with_capacity(n as usize);
    let p = v.as_mut_ptr();
    std::mem::forget(v);
    p
}

/// # Safety
/// `p` came from `alloc(n)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dealloc(p: *mut u8, n: u32) {
    drop(unsafe { Vec::from_raw_parts(p, 0, n as usize) });
}

/// # Safety
/// `p` points to `n` bytes of UTF-8.
unsafe fn str_at<'a>(p: *const u8, n: u32) -> &'a str {
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(p, n as usize) }).unwrap_or("")
}

fn kind(k: u32) -> Kind {
    if k == 0 { Kind::Done } else { Kind::Partial }
}

#[unsafe(no_mangle)]
pub extern "C" fn v_message(generation: u32, first_changed: u32) {
    VIEWER.with_borrow_mut(|v| v.on_message(generation.into(), first_changed.into()));
}

/// `kind`: 0 done, 1 partial. Returns 1 to use the PDF.
#[unsafe(no_mangle)]
pub extern "C" fn v_loaded(k: u32, generation: u32, n_pages: u32) -> u32 {
    VIEWER.with_borrow_mut(|v| {
        v.on_loaded(kind(k), generation.into(), n_pages.into())
            .into()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn v_n_pages() -> u32 {
    VIEWER.with_borrow(|v| v.n_pages() as u32)
}

/// Generation of the PDF that shows `page`; `u32::MAX` if none.
#[unsafe(no_mangle)]
pub extern "C" fn v_source(page: u32) -> u32 {
    VIEWER.with_borrow(|v| {
        v.source(page.into())
            .map_or(u32::MAX, |d| d.generation as u32)
    })
}

/// Whether the PDF of `generation` is still in use.
#[unsafe(no_mangle)]
pub extern "C" fn v_uses(generation: u32) -> u32 {
    VIEWER.with_borrow(|v| v.uses(generation.into()).into())
}

#[unsafe(no_mangle)]
pub extern "C" fn v_needs_redraw(page: u32) -> u32 {
    VIEWER.with_borrow(|v| v.needs_redraw(page.into()).into())
}

#[unsafe(no_mangle)]
pub extern "C" fn v_drawn(page: u32, generation: u32) {
    VIEWER.with_borrow_mut(|v| v.drawn(page.into(), generation.into()));
}

#[unsafe(no_mangle)]
pub extern "C" fn v_invalidate() {
    VIEWER.with_borrow_mut(Viewer::invalidate);
}

/// Matches source letters `before`|`after` (already letters) in rendered `text`, preferring
/// the letter at or after UTF-16 offset `prefer16`. When the letters at the spot itself have
/// no match, skips up to `max_skip` letters each way to anchor on the nearest text that does
/// (`text::anchored_split`). Read the result with `match_pos` and `match_score`.
///
/// # Safety
/// Each pointer and length is a UTF-8 string from `alloc`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn match_text(
    text: *const u8,
    text_n: u32,
    before: *const u8,
    before_n: u32,
    after: *const u8,
    after_n: u32,
    prefer16: u32,
    max_skip: u32,
) {
    let (text, before, after) = unsafe {
        (
            str_at(text, text_n),
            str_at(before, before_n),
            str_at(after, after_n),
        )
    };
    let (hay, idx) = rendered_letters(text);
    let before: Vec<char> = before.chars().collect();
    let after: Vec<char> = after.chars().collect();
    let prefer = idx
        .iter()
        .position(|&i| i >= prefer16 as usize)
        .unwrap_or(idx.len());
    let need = MIN_MATCH.min(before.len() + after.len()).max(1);
    let (pos, score, _) = anchored_split(
        &hay,
        &before,
        &after,
        prefer,
        need,
        max_skip as usize,
        ANCHOR_DIST,
    );
    let at = idx.get(pos).copied().unwrap_or(text.encode_utf16().count());
    MATCH.with_borrow_mut(|m| *m = (at as u32, score as u32));
}

#[unsafe(no_mangle)]
pub extern "C" fn match_pos() -> u32 {
    MATCH.with_borrow(|m| m.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn match_score() -> u32 {
    MATCH.with_borrow(|m| m.1)
}

thread_local! {
    /// UTF-8 output of the last call that returns a string
    static OUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// Up to `n` rendered letters before and after UTF-16 offset `at16` of `text`, written as
/// `before` NUL `after`; read with `out_ptr` and `out_len`.
///
/// # Safety
/// `text` is a UTF-8 string from `alloc`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn click_context(text: *const u8, text_n: u32, at16: u32, n: u32) {
    let text = unsafe { str_at(text, text_n) };
    let (chars, idx) = rendered_letters(text);
    let split = idx.partition_point(|&i| i < at16 as usize);
    let lo = split.saturating_sub(n as usize);
    let hi = (split + n as usize).min(chars.len());
    let mut s: String = chars[lo..split].iter().collect();
    s.push('\0');
    s.extend(&chars[split..hi]);
    OUT.with_borrow_mut(|o| *o = s.into_bytes());
}

#[unsafe(no_mangle)]
pub extern "C" fn out_ptr() -> *const u8 {
    OUT.with_borrow(|o| o.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn out_len() -> u32 {
    OUT.with_borrow(|o| o.len() as u32)
}
