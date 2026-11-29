//! Letter matching between LaTeX source and rendered PDF text; see `docs/sync.md`.
use unicode_normalization::UnicodeNormalization;
use vstd::prelude::*;

/// Fewest matching letters to trust a match; weaker matches are chance hits on common words.
pub const MIN_MATCH: usize = 12;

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

/// Letters and digits of LaTeX `text`, as `rendered_letters`, with each one's byte offset.
/// Comments, control-sequence names and arguments that are not printed (see `HIDDEN_ARG`) are
/// skipped, so the letters resemble the typeset text.
pub fn source_letters(text: &str) -> (Vec<char>, Vec<usize>) {
    let (mut chars, mut idx) = (Vec::new(), Vec::new());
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
            let start = k;
            while k < cs.len() && (cs[k].1.is_ascii_alphabetic() || cs[k].1 == '@') {
                k += 1;
            }
            if k == start {
                k += 1;
                continue;
            }
            let name: String = cs[start..k].iter().map(|(_, c)| c).collect();
            let name = name.trim_end_matches('*');
            if HIDDEN_ARG.contains(&name) || name.contains("cite") || name.ends_with("ref") {
                k = skip_args(&cs, k);
            }
            continue;
        }
        push_letters(c, i, &mut chars, &mut idx);
    }
    (chars, idx)
}

/// Index after a command's `*`, optional `[...]` arguments and first `{...}` argument at `k`.
fn skip_args(cs: &[(usize, char)], mut k: usize) -> usize {
    let skip_space = |mut k: usize| {
        while k < cs.len() && cs[k].1.is_whitespace() {
            k += 1;
        }
        k
    };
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
