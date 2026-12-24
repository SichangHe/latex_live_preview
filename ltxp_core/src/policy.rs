//! The server's remaining decisions, kept pure: parsing driver event lines, when to rerun TeX
//! (and bibtex/biber) so cross-references settle, and what a file change on disk triggers.
use crate::sched::{Event, Gen, Pid};
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use vstd::prelude::*;

/// A driver event line (`GEN KIND ...`, see `engine/driver.lua`), with input files still raw
/// names as TeX reported them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RawEvent {
    Event(Event<String>),
    Error { generation: Gen, msg: String },
}

/// Parses one driver event line; `None` for anything malformed.
pub fn parse_event_line(line: &str) -> Option<RawEvent> {
    let mut parts = line.splitn(3, ' ');
    let generation = parts.next()?.parse::<Gen>().ok()?;
    let kind = parts.next()?;
    let rest = parts.next().unwrap_or("");
    let mut args = rest.split(' ');
    let ev = match kind {
        "snap" => {
            let page = args.next()?.parse::<u64>().ok()?;
            let sub = args.next()?.parse::<u64>().ok()?;
            let pid = args.next()?.parse::<Pid>().ok()?;
            let max_read = rest
                .splitn(4, ' ')
                .nth(3)
                .unwrap_or("")
                .split('\t')
                .filter_map(|kv| kv.rsplit_once(':'))
                .filter_map(|(f, n)| Some((f.to_string(), n.parse::<usize>().ok()?)))
                .filter(|(f, _)| !f.is_empty())
                .collect();
            Event::Snap {
                generation,
                page,
                sub,
                pid,
                max_read,
            }
        }
        "run" => Event::Run {
            generation,
            pid: args.nth(1)?.parse().ok()?,
        },
        "partial" => Event::Partial {
            generation,
            dir: args.nth(1).filter(|d| !d.is_empty())?.into(),
        },
        "done" => Event::Done {
            generation,
            dir: args.next().filter(|d| !d.is_empty())?.into(),
        },
        "error" => {
            return Some(RawEvent::Error {
                generation,
                msg: rest.into(),
            });
        }
        _ => return None,
    };
    Some(RawEvent::Event(ev))
}

/// The bibliography tool a finished run needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bib {
    None,
    Bibtex,
    Biber,
}

/// `biber` if the run wrote a `.bcf` (biblatex), `bibtex` if its `.aux` names databases.
pub fn bib_tool(has_bcf: bool, aux: &str) -> Bib {
    if has_bcf {
        Bib::Biber
    } else if aux.contains("\\bibdata") {
        Bib::Bibtex
    } else {
        Bib::None
    }
}

verus! {

/// What to do after a done PDF.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rerun {
    No,
    /// compile again from the run's aux files
    Cold,
    /// run bibtex/biber in the run dir, then compile again from its aux files
    BibThenCold,
}

/// Cross-references and citations settle over runs: rerun when the finished run wrote aux
/// files different from those it started with, at most `max` times in a row without a user
/// change (`reruns` counts them); `force` (a `.bib` changed) always reruns.
pub fn rerun_decision(aux_changed: bool, force: bool, reruns: u32, max: u32, needs_bib: bool) -> (r: Rerun)
    ensures
        r != Rerun::No <==> (force || (aux_changed && reruns < max)),
        r == Rerun::BibThenCold ==> needs_bib,
        r == Rerun::Cold ==> !needs_bib,
{
    if !force && (!aux_changed || reruns >= max) {
        Rerun::No
    } else if needs_bib {
        Rerun::BibThenCold
    } else {
        Rerun::Cold
    }
}

/// What a file change on disk triggers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskChange {
    Ignore,
    /// a TeX input changed from this 0-based line on
    Edit(usize),
    /// a `.bib` changed: rerun bibtex/biber and recompile
    Bib,
    /// a non-input changed while TeX ran: decide after the run (`Deferred`)
    Later,
    /// something else the build uses (image, package) changed: recompile from scratch,
    /// seeded with the last done PDF's aux files if there is one
    Cold,
}

/// Decides what a changed file triggers. A file open in the editor is the editor's to report;
/// unchanged content is no change; a non-input written while TeX runs waits for the run to end,
/// since it may be someone's change or the output of TeX's own shell-escape tools.
/// `first_diff` is the first changed line of an input whose old text is known (else 0).
pub fn disk_change(in_editor: bool, content_changed: bool, is_input: bool, busy: bool, is_bib: bool, first_diff: usize) -> (r: DiskChange)
    ensures
        (in_editor || !content_changed) ==> r == DiskChange::Ignore,
        r is Edit ==> is_input,
        r == DiskChange::Later <==> (!in_editor && content_changed && !is_input && busy),
{
    if in_editor || !content_changed {
        DiskChange::Ignore
    } else if is_input {
        DiskChange::Edit(first_diff)
    } else if busy {
        DiskChange::Later
    } else if is_bib {
        DiskChange::Bib
    } else {
        DiskChange::Cold
    }
}

} // verus!

/// Runs in a row during which a file may change and still be applied at once; after more, it
/// looks written by TeX's own tools, and applying it at once would compile forever.
const MAX_DEFERRED_STREAK: u32 = 2;
/// The longest wait before applying such a file.
const MAX_RETRY_DELAY_S: u32 = 3600;

/// Changes to non-inputs seen while TeX ran, to apply once it is idle. None is ever dropped: a
/// file that keeps changing during runs is applied after a delay that doubles each time.
#[derive(Debug)]
pub struct Deferred<F> {
    pending: HashSet<F>,
    /// finished runs in a row during which each file changed
    streak: HashMap<F, u32>,
    /// files to be applied when their delay is over
    waiting: HashSet<F>,
}

impl<F> Default for Deferred<F> {
    fn default() -> Self {
        Self {
            pending: HashSet::new(),
            streak: HashMap::new(),
            waiting: HashSet::new(),
        }
    }
}

impl<F: Eq + Hash + Clone> Deferred<F> {
    pub fn note(&mut self, file: F) {
        self.pending.insert(file);
    }

    /// A run ended and no other started: the changed files, each with the seconds to wait before
    /// applying it (then call `retry_due`). A file already waiting is not listed again.
    pub fn after_run(&mut self) -> Vec<(F, u32)> {
        let (pending, waiting) = (&self.pending, &self.waiting);
        self.streak
            .retain(|f, _| pending.contains(f) || waiting.contains(f));
        let mut apply = vec![];
        for file in self.pending.drain() {
            if self.waiting.contains(&file) {
                continue;
            }
            let n = self.streak.entry(file.clone()).or_insert(0);
            *n = n.saturating_add(1);
            let delay_s = match n.checked_sub(MAX_DEFERRED_STREAK + 1) {
                None => 0,
                Some(doublings) => (1 << doublings.min(12)).min(MAX_RETRY_DELAY_S),
            };
            if delay_s > 0 {
                self.waiting.insert(file.clone());
            }
            apply.push((file, delay_s));
        }
        apply
    }

    /// The wait for `file` is over.
    pub fn retry_due(&mut self, file: &F) {
        self.waiting.remove(file);
    }
}

/// Index of the first line where `a` and `b` differ (their common line count if one is a
/// prefix of the other).
pub fn first_diff_line(a: &str, b: &str) -> usize {
    a.split('\n')
        .zip(b.split('\n'))
        .take_while(|(x, y)| x == y)
        .count()
}
