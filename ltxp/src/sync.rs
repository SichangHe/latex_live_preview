//! SyncTeX queries refined to exact characters by letter matching; see `docs/sync.md`.
//! The matching itself is in `ltxp_core::text`, shared with the browser viewer.
pub use ltxp_core::text::{
    ANCHOR_DIST, MIN_MATCH, Macros, anchored_split, byte2pos, collect_macros, line_starts,
    pos2byte, source_letters,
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
fn synctex(args: &[&str]) -> Vec<Vec<(String, String)>> {
    let Ok(out) = Command::new("synctex").args(args).output() else {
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
}

// 🧑 "clicking on the preview would teleport. The editor cursor at exactly the correct spot, as opposed to teleporting nearby."
/// PDF point to (file, line, UTF-16 column); `read_text(file)` gives the current source.
pub fn inverse(
    c: &Click,
    read_text: impl Fn(&Path) -> Option<String>,
) -> Option<(PathBuf, usize, usize)> {
    let recs = synctex(&[
        "edit",
        "-o",
        &format!("{}:{}:{}:{}", c.page, c.x, c.y, c.pdf.display()),
    ]);
    let rec = recs.first()?;
    let file = PathBuf::from(field(rec, "Input")?);
    let file = file.canonicalize().unwrap_or(file);
    let line = field(rec, "Line")?.parse::<usize>().ok()?.saturating_sub(1);
    let Some(text) = read_text(&file) else {
        return Some((file, line, 0));
    };
    let starts = line_starts(&text);
    let line = line.min(starts.len() - 1);
    let want = c.before.len() + c.after.len();
    let need = MIN_MATCH.min(want).max(1);
    // Near SyncTeX's line, anchor on the nearest text that matches; file-wide, only exact.
    let near = |lo: usize, hi: usize, skip: usize| {
        let (hay, idx) = source_letters(&text[lo..hi], &c.macros);
        let prefer = idx
            .iter()
            .position(|&i| lo + i >= starts[line])
            .unwrap_or(idx.len());
        let (pos, score, _) =
            anchored_split(&hay, &c.before, &c.after, prefer, need, skip, ANCHOR_DIST);
        let off = idx
            .get(pos)
            .map(|i| lo + i)
            .or_else(|| idx.last().map(|i| lo + i + 1));
        (score, off)
    };
    let hi = starts
        .get(line + WINDOW_LINES + 1)
        .copied()
        .unwrap_or(text.len());
    let mut m = near(starts[line.saturating_sub(WINDOW_LINES)], hi, ANCHOR_SKIP);
    if (m.0 as f64) < MIN_FIT * want as f64 {
        let all = near(0, text.len(), 0);
        if all.0 > m.0 && all.0 as f64 >= MIN_FAR_FIT * want as f64 && all.0 >= need {
            m = all;
        }
    }
    match m {
        (score, Some(off)) if score >= need => {
            let (l, col) = byte2pos(&text, &starts, off);
            Some((file, l, col))
        }
        _ => Some((file, line, 0)),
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
) -> Option<Value> {
    let recs = synctex(&[
        "view",
        "-i",
        &format!("{}:{}:{}", line + 1, col16 + 1, file.display()),
        "-o",
        &pdf.display().to_string(),
    ]);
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
    let first = records.first()?.clone();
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
    }))
}
