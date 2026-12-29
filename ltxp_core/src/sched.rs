// 🧑 "This also needs to work for very long documents. So you need incremental change support."
//! Which TeX process to resume, start or kill, and which pages changed; see `docs/engine.md`.
//! Pure: the server feeds it driver events and editor edits, and carries out its `Action`s.
use std::collections::HashMap;
use std::hash::Hash;
use vstd::prelude::*;

pub type Gen = u64;
pub type Pid = i32;
/// Snapshot position: pages shipped, then paragraphs since (0 = right at the page end).
pub type SnapKey = (u64, u64);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Partial,
    Done,
}

/// A complete PDF of generation `generation`: pages before `first_changed` equal those of the last
/// done PDF delivered before it; `seed` identifies the aux files its lineage started from.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Pdf {
    pub generation: Gen,
    pub kind: Kind,
    pub first_changed: u64,
    pub dir: String,
    pub seed: u64,
}

/// A driver event (`engine/driver.lua`), with input file names already resolved to `F`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event<F> {
    /// a snapshot parked at `(page, sub)`, having read each file up to the given line
    Snap {
        generation: Gen,
        page: u64,
        sub: u64,
        pid: Pid,
        max_read: Vec<(F, usize)>,
    },
    /// a snapshot's clone started running `generation`
    Run {
        generation: Gen,
        pid: Pid,
    },
    Partial {
        generation: Gen,
        dir: String,
    },
    Done {
        generation: Gen,
        dir: String,
    },
}

/// What the server must do.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Action {
    /// tell snapshot `pid` to fork a clone running `generation`
    Go {
        pid: Pid,
        generation: Gen,
    },
    /// tell snapshot `pid` to exit
    Quit {
        pid: Pid,
    },
    Kill {
        pid: Pid,
    },
    /// start a fresh TeX process for `generation`, from the aux files in `seed_dir` if given; report
    /// its pid with `Scheduler::started`
    StartCold {
        generation: Gen,
        seed_dir: Option<String>,
    },
    /// call `Scheduler::on_watchdog(generation)` after a while
    ArmWatchdog {
        generation: Gen,
    },
    Log(String),
}

struct Snap<F> {
    pid: Pid,
    max_read: HashMap<F, usize>,
    generation: Gen,
}

pub struct Scheduler<F> {
    /// parked snapshots, sorted by key
    snaps: Vec<(SnapKey, Snap<F>)>,
    /// each parked snapshot costs ~4 MB; beyond `max_snaps`, keep only page-end snapshots of
    /// pages divisible by `stride`
    max_snaps: usize,
    stride: u64,
    generation: Gen,
    /// latest generation compiled from scratch
    cold_generation: Gen,
    first_changed: u64,
    /// a done PDF was delivered since `first_changed` was last reset
    delivered: bool,
    seed_of: HashMap<Gen, u64>,
    /// pids running the current generation
    running: Vec<Pid>,
    /// resumed generation and its snapshot, until the clone reports
    awaiting: Option<(Gen, SnapKey)>,
}

verus! {

/// Index of the last snapshot that is not stale.
pub fn pick_resume(stale: &[bool]) -> (r: Option<usize>)
    ensures
        r is Some ==> r->0 < stale.len() && !stale[r->0 as int]
            && forall|j: int| r->0 < j < stale.len() ==> #[trigger] stale[j],
        r is None ==> forall|j: int| 0 <= j < stale.len() ==> #[trigger] stale[j],
{
    let mut i = stale.len();
    while i > 0
        invariant
            i <= stale.len(),
            forall|j: int| i <= j < stale.len() ==> #[trigger] stale[j],
        decreases i,
    {
        if !stale[i - 1] {
            return Some(i - 1);
        }
        i -= 1;
    }
    None
}

/// The first page that may differ from the last delivered done PDF, after pages from `page` on
/// changed. Until a done PDF is delivered, changes accumulate.
pub fn mark_changed(first_changed: u64, delivered: bool, page: u64) -> (r: u64)
    ensures
        delivered ==> r == page,
        !delivered ==> r <= first_changed && r <= page && (r == first_changed || r == page),
{
    if delivered || page < first_changed { page } else { first_changed }
}

/// Whether snapshot `(page, sub)` survives thinning with `stride`: all while `stride` is 1,
/// then only page ends of pages divisible by `stride`.
pub open spec fn keeps_spec(stride: u64, page: u64, sub: u64) -> bool {
    stride == 1 || (sub == 0 && page % stride == 0)
}

pub fn keeps(stride: u64, page: u64, sub: u64) -> (r: bool)
    requires stride > 0,
    ensures r == keeps_spec(stride, page, sub),
{
    stride == 1 || (sub == 0 && page % stride == 0)
}

} // verus!

impl<F: Eq + Hash + Clone> Scheduler<F> {
    pub fn new(max_snaps: usize) -> Self {
        Self {
            snaps: vec![],
            max_snaps: max_snaps.max(1),
            stride: 1,
            generation: 0,
            cold_generation: 0,
            first_changed: 1,
            delivered: true,
            seed_of: HashMap::new(),
            running: vec![],
            awaiting: None,
        }
    }

    pub fn generation(&self) -> Gen {
        self.generation
    }

    pub fn n_snaps(&self) -> usize {
        self.snaps.len()
    }

    /// Pids of all parked snapshots.
    pub fn snap_pids(&self) -> Vec<Pid> {
        self.snaps.iter().map(|(_, s)| s.pid).collect()
    }

    /// Pids running the current generation.
    pub fn running(&self) -> &[Pid] {
        &self.running
    }

    /// The process `pid` is gone. Returns whether it was running a generation that now never
    /// finishes: nothing is compiling then.
    pub fn on_dead(&mut self, pid: Pid) -> bool {
        let n = self.running.len();
        self.running.retain(|&p| p != pid);
        self.running.len() < n
    }

    /// Whether TeX reads `file`, per the snapshots.
    pub fn reads(&self, file: &F) -> bool {
        self.snaps
            .iter()
            .any(|(_, s)| s.max_read.contains_key(file))
    }

    /// A generation is compiling.
    pub fn busy(&self) -> bool {
        !self.running.is_empty() || self.awaiting.is_some()
    }

    fn drop_snap_at(&mut self, i: usize, out: &mut Vec<Action>) {
        let (_, s) = self.snaps.remove(i);
        out.push(Action::Quit { pid: s.pid });
    }

    /// Drops snapshots up to `key` of runs before the latest cold one, which has now passed them.
    /// A single one left over keeps the memory of its whole run (0.45 GB with `acmart`).
    fn drop_outdated(&mut self, key: SnapKey, out: &mut Vec<Action>) {
        for i in (0..self.snaps.len()).rev() {
            let (k, s) = &self.snaps[i];
            if *k <= key && s.generation < self.cold_generation {
                self.drop_snap_at(i, out);
            }
        }
    }

    fn kill_running(&mut self, out: &mut Vec<Action>) {
        out.extend(self.running.drain(..).map(|pid| Action::Kill { pid }));
    }

    fn change_from(&mut self, page: u64) {
        self.first_changed = mark_changed(self.first_changed, self.delivered, page);
        self.delivered = false;
    }

    /// Compiles from scratch, starting from `seed`'s aux files (dir, content hash) if given.
    /// Existing snapshots stay usable until the new run replaces them.
    pub fn cold(&mut self, seed: Option<(String, u64)>) -> Vec<Action> {
        let mut out = vec![];
        self.kill_running(&mut out);
        self.awaiting = None;
        self.generation += 1;
        self.cold_generation = self.generation;
        self.change_from(1);
        if seed.is_none() {
            self.stride = 1;
        }
        self.seed_of
            .insert(self.generation, seed.as_ref().map_or(0, |s| s.1));
        out.push(Action::StartCold {
            generation: self.generation,
            seed_dir: seed.map(|s| s.0),
        });
        out
    }

    /// The process started for `StartCold { generation }` has `pid`.
    pub fn started(&mut self, generation: Gen, pid: Pid) -> Vec<Action> {
        if generation == self.generation {
            self.running = vec![pid];
            vec![]
        } else {
            vec![Action::Kill { pid }]
        }
    }

    /// Recompiles after `file` changed from 1-based `line` on: resumes the latest snapshot that
    /// has not read that line; snapshots that have are dropped.
    pub fn edit(&mut self, file: &F, line: usize) -> Vec<Action> {
        let stale: Vec<bool> = self
            .snaps
            .iter()
            .map(|(_, s)| s.max_read.get(file).is_some_and(|&n| n >= line))
            .collect();
        let best = pick_resume(&stale);
        let mut out = vec![];
        let best_key = best.map(|i| self.snaps[i].0);
        for i in (0..stale.len()).rev().filter(|&i| stale[i]) {
            self.drop_snap_at(i, &mut out);
        }
        let Some(key) = best_key else {
            out.extend(self.cold(None));
            return out;
        };
        self.kill_running(&mut out);
        self.generation += 1;
        self.change_from(key.0 + 1);
        let i = self.index(key).expect("best snapshot is kept");
        let snap = &self.snaps[i].1;
        let seed = self.seed_of.get(&snap.generation).copied().unwrap_or(0);
        self.seed_of.insert(self.generation, seed);
        out.push(Action::Go {
            pid: snap.pid,
            generation: self.generation,
        });
        self.awaiting = Some((self.generation, key));
        out.push(Action::ArmWatchdog {
            generation: self.generation,
        });
        out.push(Action::Log(format!(
            "gen {}: resume after page {} (+{} paragraphs)",
            self.generation, key.0, key.1
        )));
        out
    }

    fn index(&self, key: SnapKey) -> Option<usize> {
        self.snaps.binary_search_by_key(&key, |(k, _)| *k).ok()
    }

    /// The watchdog armed for `generation` fired: if its clone never reported, the snapshot is dead.
    pub fn on_watchdog(&mut self, generation: Gen) -> Vec<Action> {
        match self.awaiting {
            Some((g, key)) if g == generation && self.generation == generation => {
                let mut out = vec![Action::Log(format!(
                    "gen {generation}: snapshot after page {} did not resume; cold start",
                    key.0
                ))];
                if let Some(i) = self.index(key) {
                    self.drop_snap_at(i, &mut out);
                }
                out.extend(self.cold(None));
                out
            }
            _ => vec![],
        }
    }

    /// Handles one driver event; returns a PDF that became complete.
    pub fn on_event(&mut self, ev: Event<F>) -> (Vec<Action>, Option<Pdf>) {
        let mut out = vec![];
        let ev_gen = match &ev {
            Event::Snap { generation, .. }
            | Event::Run { generation, .. }
            | Event::Partial { generation, .. }
            | Event::Done { generation, .. } => *generation,
        };
        if ev_gen != self.generation {
            match ev {
                Event::Snap { pid, .. } => out.push(Action::Quit { pid }),
                Event::Run { pid, .. } => out.push(Action::Kill { pid }),
                _ => {}
            }
            return (out, None);
        }
        let pdf = |s: &Self, kind, dir| Pdf {
            generation: ev_gen,
            kind,
            first_changed: s.first_changed,
            dir,
            seed: s.seed_of.get(&ev_gen).copied().unwrap_or(0),
        };
        match ev {
            Event::Snap {
                page,
                sub,
                pid,
                max_read,
                ..
            } => {
                if !keeps(self.stride, page, sub) {
                    out.push(Action::Quit { pid });
                    return (out, None);
                }
                let snap = Snap {
                    pid,
                    max_read: max_read.into_iter().collect(),
                    generation: ev_gen,
                };
                match self.snaps.binary_search_by_key(&(page, sub), |(k, _)| *k) {
                    Ok(i) => {
                        let old = std::mem::replace(&mut self.snaps[i].1, snap);
                        out.push(Action::Quit { pid: old.pid });
                    }
                    Err(i) => self.snaps.insert(i, ((page, sub), snap)),
                }
                if ev_gen == self.cold_generation {
                    self.drop_outdated((page, sub), &mut out);
                }
                while self.snaps.len() > self.max_snaps && self.stride < u64::MAX / 2 {
                    self.stride *= 2;
                    for i in (0..self.snaps.len()).rev() {
                        let (p, s) = self.snaps[i].0;
                        if !keeps(self.stride, p, s) {
                            self.drop_snap_at(i, &mut out);
                        }
                    }
                }
                (out, None)
            }
            Event::Run { pid, .. } => {
                self.awaiting = None;
                self.running.push(pid);
                (out, None)
            }
            Event::Partial { dir, .. } => {
                let p = pdf(self, Kind::Partial, dir);
                (out, Some(p))
            }
            Event::Done { dir, .. } => {
                let p = pdf(self, Kind::Done, dir);
                self.delivered = true;
                self.running.clear();
                if ev_gen == self.cold_generation {
                    self.drop_outdated((u64::MAX, u64::MAX), &mut out);
                }
                let live: Vec<Gen> = self.snaps.iter().map(|(_, s)| s.generation).collect();
                let cur = self.generation;
                self.seed_of.retain(|g, _| *g == cur || live.contains(g));
                (out, Some(p))
            }
        }
    }

    /// Stops tracking everything; the server kills the process groups.
    pub fn close(&mut self) -> Vec<Action> {
        let mut out = vec![];
        self.kill_running(&mut out);
        for i in (0..self.snaps.len()).rev() {
            self.drop_snap_at(i, &mut out);
        }
        self.awaiting = None;
        out
    }
}
