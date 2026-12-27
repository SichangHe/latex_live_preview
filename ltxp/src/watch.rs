//! Project directory watching by polling, so changes made outside the editor recompile. Polling
//! is portable (Linux, macOS) and copes with new directories and atomic renames alike.
use crate::Msg;
use crate::sandbox::{SHARED_MARK, shared_root};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, SystemTime};

const POLL: Duration = Duration::from_millis(300);
const MAX_DIRS: usize = 512;
const MAX_DEPTH: usize = 4;

/// Modification time and size of every non-hidden file under `root` passing `want`, and the marks
/// of shared folders, whose time and size stay the same.
/// Costs 1 metadata lookup per non-hidden entry, in at most `MAX_DIRS` folders; reads no content.
fn scan(root: &Path, want: fn(&Path) -> bool) -> HashMap<PathBuf, (SystemTime, u64)> {
    let mut files = HashMap::new();
    let mark = (SystemTime::UNIX_EPOCH, 0);
    if let Some(shared) = shared_root(root) {
        files.insert(shared.join(SHARED_MARK), mark);
    }
    let (mut stack, mut n_dirs) = (vec![(root.to_path_buf(), 0)], 0);
    while let Some((dir, depth)) = stack.pop() {
        n_dirs += 1;
        if n_dirs > MAX_DIRS {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                let root = root.display();
                crate::log(&format!(
                    "{root} has over {MAX_DIRS} folders; not watching all"
                ));
            });
            break;
        }
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if e.file_name().as_encoded_bytes().starts_with(b".") {
                if e.file_name() == SHARED_MARK && e.path().is_dir() {
                    files.insert(e.path(), mark);
                }
                continue;
            }
            let Ok(meta) = e.metadata() else { continue };
            if meta.is_dir() {
                if depth < MAX_DEPTH {
                    stack.push((e.path(), depth + 1));
                }
            } else if want(&e.path()) {
                files.insert(
                    e.path(),
                    (
                        meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                        meta.len(),
                    ),
                );
            }
        }
    }
    files
}

/// Sends `Msg::Fs(path)` for each file under `root` passing `want` that appears, changes or goes,
/// for the mark of each shared folder there or above, also those that exist already,
/// and for each changing file received on `extra` (inputs outside `root`, e.g. `../x.tex`).
/// Runs a `scan` every `POLL` for as long as the preview lives.
pub fn spawn(root: PathBuf, want: fn(&Path) -> bool, extra: Receiver<PathBuf>, tx: Sender<Msg>) {
    std::thread::spawn(move || {
        let mut extras: Vec<PathBuf> = vec![];
        let stamp = |p: &Path| {
            std::fs::metadata(p)
                .ok()
                .map(|m| (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len()))
        };
        let scan_all = |extras: &[PathBuf]| {
            let mut files = scan(&root, want);
            files.extend(extras.iter().filter_map(|p| Some((p.clone(), stamp(p)?))));
            files
        };
        let mut seen = scan_all(&extras);
        seen.retain(|path, _| !path.ends_with(SHARED_MARK));
        // gone at the last poll; an editor's save can leave a file missing for a moment
        let mut missing = HashSet::new();
        loop {
            std::thread::sleep(POLL);
            for p in extra.try_iter() {
                // keep an older stamp: the file may have changed since the last poll
                if let Some(s) = stamp(&p) {
                    seen.entry(p.clone()).or_insert(s);
                }
                extras.push(p);
            }
            let mut now = scan_all(&extras);
            let mut still_missing = HashSet::new();
            for (path, stamp) in seen.iter().filter(|(p, _)| !now.contains_key(*p)) {
                if !missing.contains(path) {
                    still_missing.insert((path.clone(), *stamp));
                } else if tx.send(Msg::Fs(path.clone())).is_err() {
                    return;
                }
            }
            missing = still_missing.iter().map(|(p, _)| p.clone()).collect();
            for (path, stamp) in &now {
                if seen.get(path) != Some(stamp) && tx.send(Msg::Fs(path.clone())).is_err() {
                    return;
                }
            }
            now.extend(still_missing);
            seen = now;
        }
    });
}
