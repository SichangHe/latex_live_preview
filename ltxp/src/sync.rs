//! SyncTeX queries refined to exact characters by letter matching; see `docs/sync.md`.
//! The matching itself is in `ltxp_core::text`, shared with the browser viewer.
use crate::sandbox::Inside;
pub use ltxp_core::text::{
    ANCHOR_DIST, MIN_MATCH, Macros, anchored_split, byte2pos, collect_macros, line_starts,
    pos2byte, source_letters, unique_split,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

const WINDOW_LINES: usize = 6;
/// Letters of context on each side of a spot; long enough to skip past a formula and still match.
const CONTEXT_CHARS: usize = 80;
// 🧑 "if you cannot find where a thing is, you look forward and backward to find things you can indeed map back"
/// Most letters to skip on each side of a spot whose own letters have no match (math, symbols).
const ANCHOR_SKIP: usize = 60;
/// Below this fraction of context letters matched near the SyncTeX line, search the file.
const MIN_FIT: f64 = 0.8;
/// A match elsewhere in the file must cover at least this fraction of the context letters,
/// since SyncTeX's line is wrong there and nearby repeated phrases would otherwise win.
const MIN_FAR_FIT: f64 = 0.5;

/// Runs `synctex` and splits its output into records, each starting at an `Output:` line.
/// Blocks on a new process that reads the document's whole SyncTeX file.
fn synctex(inside: &Inside, args: &[&str]) -> Vec<Vec<(String, String)>> {
    let mut command = Command::new("synctex");
    inside.prepare(&mut command);
    let Ok(out) = command.args(args).output() else {
        return vec![];
    };
    let mut recs: Vec<Vec<(String, String)>> = Vec::new();
    for l in String::from_utf8_lossy(&out.stdout).lines() {
        let Some((k, v)) = l.split_once(':') else {
            continue;
        };
        match recs.last_mut() {
            _ if k == "Output" => recs.push(vec![]),
            Some(r) => r.push((k.into(), v.into())),
            None => {}
        }
    }
    recs
}

fn field<'a>(rec: &'a [(String, String)], k: &str) -> Option<&'a str> {
    rec.iter()
        .find(|(key, _)| key == k)
        .map(|(_, v)| v.as_str())
}

pub struct Click {
    pub pdf: PathBuf,
    pub page: u64,
    pub x: f64,
    pub y: f64,
    pub before: Vec<char>,
    pub after: Vec<char>,
    /// the document's argument-free text macros, expanded when reading source letters
    pub macros: std::sync::Arc<Macros>,
    /// the project's own input files, searched when SyncTeX names none of them
    pub files: Vec<PathBuf>,
    pub inside: Inside,
}

/// Whether `file` belongs to the TeX distribution rather than the project. SyncTeX sometimes
/// maps whole pages into package code (e.g. pgf's fading library); a click never belongs there.
pub fn is_system_file(file: &Path) -> bool {
    let s = file.to_string_lossy();
    s.contains("/texmf") || s.contains("/texlive/") || s.contains("/TeX/")
}

// 🧑 "clicking on the preview would teleport. The editor cursor at exactly the correct spot, as opposed to teleporting nearby."
/// PDF point to (file, line, UTF-16 column); `read_text(file)` gives the current source.
pub fn inverse(
    c: &Click,
    read_text: impl Fn(&Path) -> Option<String>,
) -> Option<(PathBuf, usize, usize)> {
    // SyncTeX can name the wrong file or line, e.g. at the boundary of two macros' arguments;
    // also ask about points beside the click on the same text line, and keep the candidate
    // whose source text matches the clicked text best. The click point's own answer wins ties.
    let mut cands: Vec<(PathBuf, usize)> = vec![];
    for dx in [0.0, -30.0, 30.0, -80.0, 80.0] {
        let recs = synctex(
            &c.inside,
            &[
                "edit",
                "-o",
                &format!("{}:{}:{}:{}", c.page, c.x + dx, c.y, c.pdf.display()),
            ],
        );
        let Some(rec) = recs.first() else { continue };
        let (Some(file), Some(line)) = (
            field(rec, "Input"),
            field(rec, "Line").and_then(|l| l.parse::<usize>().ok()),
        ) else {
            continue;
        };
        let file = PathBuf::from(file);
        let cand = (file.canonicalize().unwrap_or(file), line.saturating_sub(1));
        if !is_system_file(&cand.0) && !cands.contains(&cand) {
            cands.push(cand);
        }
    }
    // SyncTeX named only distribution files: the click's letters must find their own place
    // among the project's files.
    let fallback = cands.is_empty();
    if fallback {
        cands = c
            .files
            .iter()
            .filter(|f| !is_system_file(f))
            .map(|f| (f.clone(), 0))
            .collect();
    }
    let first = cands.first()?.clone();
    let mut best: Option<(Fit, PathBuf, usize, usize)> = None;
    for (i, (file, line)) in cands.into_iter().enumerate() {
        let Some(text) = read_text(&file) else {
            continue;
        };
        let Some((mut fit, l, col)) = match_in(c, &text, line) else {
            continue;
        };
        // few letters only count as the spot in the file SyncTeX names for the click itself
        if let Fit::Unique(score) = fit
            && i > 0
        {
            fit = Fit::Nearby(score);
        }
        if best.as_ref().is_none_or(|b| fit > b.0) {
            best = Some((fit, file, l, col));
        }
    }
    match best {
        Some((_, f, l, col)) => Some((f, l, col)),
        None if fallback => None,
        None => Some((first.0, first.1, 0)),
    }
}

/// How well a spot matches the click; later variants are better, then more letters.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Fit {
    /// only text some letters away from the click matches
    Nearby(usize),
    /// few letters right at the click match, but nowhere else near SyncTeX's line as well
    Unique(usize),
    /// at least `MIN_MATCH` letters right at the click match
    Exact(usize),
}

/// The spot in `text` best matching the click's letters, near 0-based `line` (anchoring on
/// nearby text if the spot itself has no match), else anywhere in the file if that fits much
/// better. Returns (fit, line, UTF-16 column), or None without a confident match.
fn match_in(c: &Click, text: &str, line: usize) -> Option<(Fit, usize, usize)> {
    let starts = line_starts(text);
    let line = line.min(starts.len() - 1);
    let want = c.before.len() + c.after.len();
    let need = MIN_MATCH.min(want).max(1);
    let near = |lo: usize, hi: usize, skip: usize| {
        let (hay, idx) = source_letters(&text[lo..hi], &c.macros);
        let prefer = idx
            .iter()
            .position(|&i| lo + i >= starts[line])
            .unwrap_or(idx.len());
        let (mut pos, mut score, skipped) =
            anchored_split(&hay, &c.before, &c.after, prefer, need, skip, ANCHOR_DIST);
        let mut fit = (score >= need).then_some(if skipped == 0 {
            Fit::Exact(score)
        } else {
            Fit::Nearby(score)
        });
        if skip > 0
            && !matches!(fit, Some(Fit::Exact(_)))
            && let Some(u) = unique_split(&hay, &c.before, &c.after)
            // else the clicked word is one LaTeX printed, like `Theorem 3`, and the match is the
            // same word elsewhere
            && (fit.is_none() || u.0.abs_diff(pos) <= skipped)
        {
            (pos, score) = u;
            fit = Some(Fit::Unique(score));
        }
        let off = idx
            .get(pos)
            .map(|i| lo + i)
            // past the last letter, which may take several bytes
            .or_else(|| {
                let last = lo + idx.last()?;
                Some(last + text[last..].chars().next().map_or(0, char::len_utf8))
            });
        (score, fit, off)
    };
    let hi = starts
        .get(line + WINDOW_LINES + 1)
        .copied()
        .unwrap_or(text.len());
    let mut m = near(starts[line.saturating_sub(WINDOW_LINES)], hi, ANCHOR_SKIP);
    if (m.0 as f64) < MIN_FIT * want as f64 {
        let all = near(0, text.len(), 0);
        if all.0 > m.0 && all.0 as f64 >= MIN_FAR_FIT * want as f64 && all.1.is_some() {
            m = all;
        }
    }
    match m {
        (_, Some(fit), Some(off)) => {
            let (l, col) = byte2pos(text, &starts, off);
            Some((fit, l, col))
        }
        _ => None,
    }
}

/// For a cursor at byte `off` right after printed text: the punctuation between the last letter
/// and the cursor. The mark then belongs right after that text, not before the next letter,
/// which may be in another paragraph. None if the cursor is elsewhere.
fn end_of_text(text: &str, off: usize, macros: &Macros) -> Option<String> {
    let lo = text.floor_char_boundary(off.saturating_sub(4 * CONTEXT_CHARS));
    let (head, rest) = (&text[lo..off], &text[off..]);
    if head.ends_with(char::is_whitespace) || rest.starts_with(|c: char| !c.is_whitespace()) {
        return None;
    }
    let last = *source_letters(head, macros).1.last()?;
    let tail: String = head[last..].chars().skip(1).collect();
    let mut lines = rest.lines();
    let ends_paragraph = lines.next().is_none_or(|l| l.trim().is_empty())
        && lines
            .next()
            .is_none_or(|l| l.trim().is_empty() || l.trim_start().starts_with('\\'));
    if tail.contains("\\end") || head[last..].starts_with('\\') {
        None
    } else if tail.contains('\\') {
        // a citation or reference, whose printed form is unknown
        ends_paragraph.then(String::new)
    } else {
        Some(
            tail.chars()
                .filter(|c| !c.is_whitespace() && !"{}$".contains(*c))
                .collect(),
        )
    }
}

/// Source position to the PDF boxes SyncTeX gives for it, plus the source letters around it.
/// The viewer searches the boxes' pages (then all pages) for those letters, since SyncTeX can
/// point to the wrong lines or page.
pub fn forward(
    pdf: &Path,
    file: &Path,
    line: usize,
    col16: usize,
    text: &str,
    macros: &Macros,
    inside: &Inside,
) -> Option<Value> {
    let recs = synctex(
        inside,
        &[
            "view",
            "-i",
            &format!("{}:{}:{}", line + 1, col16 + 1, file.display()),
            "-o",
            &pdf.display().to_string(),
        ],
    );
    let records: Vec<Value> = recs
        .iter()
        .map(|rec| {
            let num = |k: &str| {
                field(rec, k)
                    .and_then(|v| v.parse::<f64>().ok())
                    .unwrap_or(0.0)
            };
            json!({
                "page": num("Page"),
                "box": { "x": num("h"), "y": num("v") - num("H"), "w": num("W"), "h": num("H") },
            })
        })
        .collect();
    // No SyncTeX record (it mapped this text into package code, e.g. pgf's fading library):
    // the viewer finds the spot by its letters alone, starting from page 1.
    let first = records
        .first()
        .cloned()
        .unwrap_or_else(|| json!({ "page": 1, "box": { "x": 0, "y": 0, "w": 0, "h": 0 } }));
    let starts = line_starts(text);
    let off = pos2byte(text, &starts, line, col16);
    let lo = text.floor_char_boundary(off.saturating_sub(4 * CONTEXT_CHARS));
    let hi = text.ceil_char_boundary((off + 4 * CONTEXT_CHARS).min(text.len()));
    let before: String = source_letters(&text[lo..off], macros)
        .0
        .into_iter()
        .rev()
        .take(CONTEXT_CHARS)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let after: String = source_letters(&text[off..hi], macros)
        .0
        .into_iter()
        .take(CONTEXT_CHARS)
        .collect();
    Some(json!({
        "page": first["page"],
        "box": first["box"],
        "records": records,
        "before": before,
        "after": after,
        "end": end_of_text(text, off, macros),
    }))
}
