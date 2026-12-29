//! Letter matching between LaTeX source and rendered PDF text; see `docs/sync.md`.
use unicode_normalization::UnicodeNormalization;
use vstd::prelude::*;

/// Fewest matching letters to trust a match; weaker matches are chance hits on common words.
pub const MIN_MATCH: usize = 12;
/// Farthest, in letters, an anchor found by skipping (`anchored_split`) may be from where
/// SyncTeX points: about three lines of text.
pub const ANCHOR_DIST: usize = 250;

/// Fewest letters to trust a match right at the spot when no other place in the searched text
/// matches as well, e.g. a short paragraph before a heading or an `\input`.
pub const MIN_UNIQUE: usize = 5;

/// Commands whose braced argument is not printed as text (keys, labels, paths, environment
/// names). Commands named `*cite*` or `*ref` are treated the same.
const HIDDEN_ARG: [&str; 15] = [
    "label",
    "begin",
    "end",
    "includegraphics",
    "input",
    "include",
    "bibliography",
    "bibliographystyle",
    "usepackage",
    "documentclass",
    "href",
    "hspace",
    "vspace",
    "setlength",
    "addtolength",
];

fn push_letters(c: char, at: usize, chars: &mut Vec<char>, idx: &mut Vec<usize>) {
    for d in c
        .nfkd()
        .flat_map(char::to_lowercase)
        .filter(|d| d.is_alphanumeric())
    {
        chars.push(d);
        idx.push(at);
    }
}

/// Letters and digits of rendered `text`, lowercased and decomposed (ligatures, accents), with
/// each one's index in `text` counted in UTF-16 units, as JavaScript strings index.
pub fn rendered_letters(text: &str) -> (Vec<char>, Vec<usize>) {
    let (mut chars, mut idx) = (Vec::new(), Vec::new());
    let mut at = 0;
    for c in text.chars() {
        push_letters(c, at, &mut chars, &mut idx);
        at += c.len_utf16();
    }
    (chars, idx)
}

/// Argument-free user macros and their bodies, e.g. `sysname` → `OurSystem`.
pub type Macros = std::collections::HashMap<String, String>;

/// Most nested macro expansions followed when computing letters.
const MAX_EXPAND_DEPTH: usize = 8;

// Text that a macro without arguments prints must be found; other macros are ignored.
/// Collects argument-free text macros defined in `text` with `\newcommand`, `\renewcommand`,
/// `\providecommand` (and starred forms) or `\def`, into `out`. Definitions with parameters
/// are left out, so their uses are ignored instead.
pub fn collect_macros(text: &str, out: &mut Macros) {
    let cs: Vec<(usize, char)> = text.char_indices().collect();
    let mut k = 0;
    while k < cs.len() {
        if cs[k].1 != '\\' {
            k += 1;
            continue;
        }
        let (cmd, after) = control_word(&cs, k + 1);
        k = after.max(k + 1);
        let is_new = matches!(
            cmd.as_str(),
            "newcommand" | "renewcommand" | "providecommand"
        );
        if !is_new && cmd != "def" {
            continue;
        }
        let mut j = skip_space(&cs, k);
        if is_new && cs.get(j).is_some_and(|c| c.1 == '*') {
            j = skip_space(&cs, j + 1);
        }
        // the macro's name: `\name` or `{\name}`
        let braced = cs.get(j).is_some_and(|c| c.1 == '{');
        if braced {
            j = skip_space(&cs, j + 1);
        }
        if !cs.get(j).is_some_and(|c| c.1 == '\\') {
            continue;
        }
        let (name, mut j) = control_word(&cs, j + 1);
        if name.is_empty() {
            continue;
        }
        if braced {
            j = skip_space(&cs, j);
            if !cs.get(j).is_some_and(|c| c.1 == '}') {
                continue;
            }
            j += 1;
        }
        j = skip_space(&cs, j);
        // parameters: `[n]` for \newcommand, `#1` before the body for \def
        if cs.get(j).is_some_and(|c| c.1 == '[' || c.1 == '#') {
            continue;
        }
        if !cs.get(j).is_some_and(|c| c.1 == '{') {
            continue;
        }
        let end = skip_group(&cs, j, '{', '}');
        let body_lo = cs[j].0 + 1;
        let body_hi = cs.get(end.saturating_sub(1)).map_or(text.len(), |c| c.0);
        let body = &text[body_lo.min(body_hi)..body_hi];
        if !body.contains('#') && (cmd != "providecommand" || !out.contains_key(&name)) {
            out.insert(name, body.to_string());
        }
        k = end;
    }
}

/// The control word (letters and `@`) starting at `k`, and the index after it.
fn control_word(cs: &[(usize, char)], mut k: usize) -> (String, usize) {
    let start = k;
    while k < cs.len() && (cs[k].1.is_ascii_alphabetic() || cs[k].1 == '@') {
        k += 1;
    }
    (cs[start..k].iter().map(|(_, c)| c).collect(), k)
}

fn skip_space(cs: &[(usize, char)], mut k: usize) -> usize {
    while k < cs.len() && cs[k].1.is_whitespace() {
        k += 1;
    }
    k
}

/// Letters and digits of LaTeX `text`, as `rendered_letters`, with each one's byte offset.
/// Comments, control-sequence names and arguments that are not printed (see `HIDDEN_ARG`) are
/// skipped, so the letters resemble the typeset text. A use of a macro in `macros` counts as
/// its expansion's letters, all at the macro's offset.
pub fn source_letters(text: &str, macros: &Macros) -> (Vec<char>, Vec<usize>) {
    let (mut chars, mut idx) = (Vec::new(), Vec::new());
    letters_into(text, macros, None, 0, &mut chars, &mut idx);
    (chars, idx)
}

/// `source_letters` of `text` into `chars`/`idx`; inside a macro expansion, every letter gets
/// offset `at` instead of its own.
fn letters_into(
    text: &str,
    macros: &Macros,
    at: Option<usize>,
    depth: usize,
    chars: &mut Vec<char>,
    idx: &mut Vec<usize>,
) {
    let cs: Vec<(usize, char)> = text.char_indices().collect();
    let mut k = 0;
    while k < cs.len() {
        let (i, c) = cs[k];
        k += 1;
        if c == '%' {
            while k < cs.len() && cs[k].1 != '\n' {
                k += 1;
            }
            continue;
        }
        if c == '\\' {
            let (name, end) = control_word(&cs, k);
            if name.is_empty() {
                k += 1;
                continue;
            }
            k = end;
            let base = name.trim_end_matches('*');
            if HIDDEN_ARG.contains(&base) || base.contains("cite") || base.ends_with("ref") {
                k = skip_args(&cs, k);
            } else if let Some(body) = macros.get(&name).filter(|_| depth < MAX_EXPAND_DEPTH) {
                letters_into(body, macros, Some(at.unwrap_or(i)), depth + 1, chars, idx);
            }
            continue;
        }
        push_letters(c, at.unwrap_or(i), chars, idx);
    }
}

/// Index after a command's `*`, optional `[...]` arguments and first `{...}` argument at `k`.
fn skip_args(cs: &[(usize, char)], mut k: usize) -> usize {
    let skip_space = |k| skip_space(cs, k);
    k = skip_space(k);
    if cs.get(k).is_some_and(|c| c.1 == '*') {
        k = skip_space(k + 1);
    }
    while cs.get(k).is_some_and(|c| c.1 == '[') {
        k = skip_group(cs, k, '[', ']');
        k = skip_space(k);
    }
    if cs.get(k).is_some_and(|c| c.1 == '{') {
        k = skip_group(cs, k, '{', '}');
    }
    k
}

/// Index after the balanced group opening at `k`.
fn skip_group(cs: &[(usize, char)], mut k: usize, open: char, close: char) -> usize {
    let mut depth = 0;
    while k < cs.len() {
        match cs[k].1 {
            '\\' => k += 1,
            c if c == open => depth += 1,
            c if c == close => {
                depth -= 1;
                if depth == 0 {
                    return k + 1;
                }
            }
            _ => {}
        }
        k += 1;
    }
    k
}

/// Byte offset of each line start.
pub fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect()
}

/// LSP position (UTF-16 column) to byte offset, clamped to the text.
pub fn pos2byte(text: &str, starts: &[usize], line: usize, col16: usize) -> usize {
    let Some(&s) = starts.get(line) else {
        return text.len();
    };
    let mut units = 0;
    for (i, c) in text[s..].char_indices() {
        if units >= col16 || c == '\n' {
            return s + i;
        }
        units += c.len_utf16();
    }
    text.len()
}

/// Byte offset to LSP (line, UTF-16 column).
pub fn byte2pos(text: &str, starts: &[usize], off: usize) -> (usize, usize) {
    let line = starts.partition_point(|&s| s <= off).saturating_sub(1);
    (line, text[starts[line]..off].encode_utf16().count())
}

verus! {

/// Letters matched going back from position `p` of `hay` against the end of `before`, counting
/// from `k`.
pub open spec fn back(hay: Seq<char>, before: Seq<char>, p: int, k: int) -> int
    decreases before.len() - k,
{
    if 0 <= k && k < before.len() && k < p && p <= hay.len() && hay[p - k - 1] == before[before.len() - k - 1] {
        back(hay, before, p, k + 1)
    } else {
        k
    }
}

/// Letters matched going forward from position `p` of `hay` against the start of `after`,
/// counting from `k`.
pub open spec fn fwd(hay: Seq<char>, after: Seq<char>, p: int, k: int) -> int
    decreases after.len() - k,
{
    if 0 <= k && k < after.len() && 0 <= p && p + k < hay.len() && hay[p + k] == after[k] {
        fwd(hay, after, p, k + 1)
    } else {
        k
    }
}

/// How well `before`|`after` fits at position `p`: the letters before `p` matching the end
/// of `before`, plus the letters from `p` matching the start of `after`.
pub open spec fn score(hay: Seq<char>, before: Seq<char>, after: Seq<char>, p: int) -> int {
    back(hay, before, p, 0) + fwd(hay, after, p, 0)
}

pub open spec fn dist(a: int, b: int) -> int {
    if a >= b { a - b } else { b - a }
}

/// Position in `hay` that best fits `before`|`after`: the highest `score`, and among equals
/// the one nearest `prefer`. Returns (position, score).
pub fn best_split(hay: &[char], before: &[char], after: &[char], prefer: usize) -> (r: (usize, usize))
    requires
        before.len() + after.len() <= usize::MAX,
        hay.len() < usize::MAX,
    ensures
        r.0 <= hay.len(),
        r.1 == score(hay@, before@, after@, r.0 as int),
        forall|q: int| #![trigger score(hay@, before@, after@, q)]
            0 <= q <= hay.len() ==> score(hay@, before@, after@, q) <= r.1,
        forall|q: int| #![trigger score(hay@, before@, after@, q)]
            0 <= q <= hay.len() && score(hay@, before@, after@, q) == r.1
            ==> dist(r.0 as int, prefer as int) <= dist(q, prefer as int),
{
    let mut best_pos: usize = 0;
    let mut best_score: usize = 0;
    let mut p: usize = 0;
    while p <= hay.len()
        invariant
            p <= hay.len() + 1,
            hay.len() < usize::MAX,
            before.len() + after.len() <= usize::MAX,
            p > 0 ==> best_pos < p,
            p > 0 ==> best_score == score(hay@, before@, after@, best_pos as int),
            forall|q: int| #![trigger score(hay@, before@, after@, q)]
                0 <= q < p ==> score(hay@, before@, after@, q) <= best_score,
            forall|q: int| #![trigger score(hay@, before@, after@, q)]
                0 <= q < p && score(hay@, before@, after@, q) == best_score
                ==> dist(best_pos as int, prefer as int) <= dist(q, prefer as int),
        decreases hay.len() + 1 - p,
    {
        let mut a: usize = 0;
        while a < before.len() && a < p && hay[p - a - 1] == before[before.len() - a - 1]
            invariant
                p <= hay.len(),
                a <= before.len(),
                a <= p,
                back(hay@, before@, p as int, a as int) == back(hay@, before@, p as int, 0),
            decreases before.len() - a,
        {
            a += 1;
        }
        let mut b: usize = 0;
        while b < after.len() && p + b < hay.len() && hay[p + b] == after[b]
            invariant
                p <= hay.len(),
                b <= after.len(),
                p + b <= hay.len(),
                fwd(hay@, after@, p as int, b as int) == fwd(hay@, after@, p as int, 0),
            decreases after.len() - b,
        {
            b += 1;
        }
        proof {
            assert(back(hay@, before@, p as int, a as int) == a);
            assert(fwd(hay@, after@, p as int, b as int) == b);
        }
        let s = a + b;
        let pd = if p >= prefer { p - prefer } else { prefer - p };
        let bd = if best_pos >= prefer { best_pos - prefer } else { prefer - best_pos };
        if p == 0 || s > best_score || (s == best_score && pd < bd) {
            best_pos = p;
            best_score = s;
        }
        p += 1;
    }
    (best_pos, best_score)
}

} // verus!

/// The position in `hay` whose letters match `before` and `after` best, with its score, if at
/// least `MIN_UNIQUE` letters match and no other position matches as well.
pub fn unique_split(hay: &[char], before: &[char], after: &[char]) -> Option<(usize, usize)> {
    let score = |p: usize| {
        let same = |(a, b): &(&char, &char)| a == b;
        let back = hay[..p].iter().rev().zip(before.iter().rev());
        back.take_while(same).count() + hay[p..].iter().zip(after).take_while(same).count()
    };
    let (mut best, mut unique) = ((0, 0), false);
    for p in 0..=hay.len() {
        let s = score(p);
        if s > best.1 {
            (best, unique) = ((p, s), true);
        } else if s == best.1 {
            unique = false;
        }
    }
    (unique && best.1 >= MIN_UNIQUE).then_some(best)
}

/// Like `best_split`, but when the letters right at the spot have no match in `hay` (math,
/// symbols, figures), looks backward and forward for the nearest text that does: skips up to
/// `max_skip` letters of `before` (from its end) or of `after` (from its start), the fewest
/// first, until that side alone matches at least `need` letters within `max_dist` letters of
/// `prefer` (an anchor further away is more likely a repeated phrase than the spot). The result
/// is then the end of the matching text before the spot, or the start of the matching text
/// after it. Returns (position, score, skipped).
pub fn anchored_split(
    hay: &[char],
    before: &[char],
    after: &[char],
    prefer: usize,
    need: usize,
    max_skip: usize,
    max_dist: usize,
) -> (usize, usize, usize) {
    let exact = best_split(hay, before, after, prefer);
    if exact.1 >= need {
        return (exact.0, exact.1, 0);
    }
    let near = |(pos, score): (usize, usize)| {
        (score >= need && pos.abs_diff(prefer) <= max_dist).then_some((pos, score))
    };
    for skip in 0..=max_skip {
        let back = (skip < before.len())
            .then(|| near(best_split(hay, &before[..before.len() - skip], &[], prefer)))
            .flatten();
        let fwd = (skip < after.len())
            .then(|| near(best_split(hay, &[], &after[skip..], prefer)))
            .flatten();
        let best = match (back, fwd) {
            (Some(b), Some(f)) => Some(if f.1 > b.1 { f } else { b }),
            (b, f) => b.or(f),
        };
        if let Some((pos, score)) = best {
            return (pos, score, skip);
        }
        if skip >= before.len() && skip >= after.len() {
            break;
        }
    }
    (exact.0, exact.1, 0)
}
