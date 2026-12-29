//! Simulation test: the scheduler and the viewer state, driven by a model of TeX processes,
//! the event pipe, editor edits, crashing snapshots, and a browser loading PDFs in any order.
//! Each seed is one random run; after it settles, the newest PDF must match a fresh layout of
//! the text, and every page in the viewer must show it. Replay one run with `SIM_SEED=n`;
//! `SIM_RUNS` sets how many runs (default 3000).
use ltxp_core::sched::{Action, Event, Pdf, Pid, Scheduler};
use ltxp_core::viewer::Viewer;
use std::collections::{BTreeMap, HashMap, VecDeque};

/// Lines per page in the model.
const LPP: usize = 4;
const MAX_SNAPS: usize = 12;
/// The one input file.
const FILE: u8 = 0;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.next() % 100 < pct
    }
}

type Page = Vec<u32>;

/// A TeX process, running or parked as a snapshot.
#[derive(Clone)]
struct Proc {
    generation: u64,
    /// the text as read when the process last opened the file
    text: Vec<u32>,
    shipped: Vec<Page>,
    building: Page,
    /// lines read so far
    line: usize,
    /// paragraph snapshots since the last page end
    sub: u64,
}

fn layout(text: &[u32]) -> Vec<Page> {
    text.chunks(LPP).map(|c| c.to_vec()).collect()
}

struct World {
    rng: Rng,
    text: Vec<u32>,
    next_line_id: u32,
    next_pid: Pid,
    running: BTreeMap<Pid, Proc>,
    parked: BTreeMap<Pid, Proc>,
    /// snapshots that died (e.g. killed for memory) but the scheduler does not know
    dead: Vec<Pid>,
    events: VecDeque<Event<u8>>,
    /// (steps left, generation) of armed watchdogs
    watchdogs: Vec<(u32, u64)>,
    pdfs: HashMap<String, Vec<Page>>,
    next_dir: u64,
    sched: Scheduler<u8>,
    /// generation of the latest `StartCold`
    cold: u64,
    // the browser
    viewer: Viewer,
    sse: VecDeque<Pdf>,
    /// (steps left, pdf) of PDFs being fetched
    loading: Vec<(u32, Pdf)>,
    /// generation -> pages of the PDFs in use
    docs: HashMap<u64, Vec<Page>>,
    shown: HashMap<u64, Page>,
    log: Vec<String>,
}

impl World {
    fn new(seed: u64) -> Self {
        let mut w = Self {
            rng: Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
            text: vec![],
            next_line_id: 0,
            next_pid: 100,
            running: BTreeMap::new(),
            parked: BTreeMap::new(),
            dead: vec![],
            events: VecDeque::new(),
            watchdogs: vec![],
            pdfs: HashMap::new(),
            next_dir: 0,
            sched: Scheduler::new(MAX_SNAPS),
            cold: 0,
            viewer: Viewer::default(),
            sse: VecDeque::new(),
            loading: vec![],
            docs: HashMap::new(),
            shown: HashMap::new(),
            log: vec![],
        };
        let n = 6 + w.rng.below(40);
        for _ in 0..n {
            let id = w.new_line();
            w.text.push(id);
        }
        // `\end{document}`: always the last line, so a process reads it before finishing
        w.text.push(0);
        w
    }

    fn new_line(&mut self) -> u32 {
        self.next_line_id += 1;
        self.next_line_id
    }

    fn pid(&mut self) -> Pid {
        self.next_pid += 1;
        self.next_pid
    }

    fn act(&mut self, actions: Vec<Action>) {
        for a in actions {
            self.log.push(format!("  {a:?}"));
            match a {
                Action::Go { pid, generation } => {
                    if self.dead.contains(&pid) {
                        continue;
                    }
                    let snap = self
                        .parked
                        .get(&pid)
                        .unwrap_or_else(|| panic!("Go to unknown snapshot {pid}"));
                    assert_eq!(
                        snap.text[..snap.line],
                        self.text[..snap.line.min(self.text.len())],
                        "resumed a snapshot that read lines changed since"
                    );
                    let mut clone = snap.clone();
                    clone.generation = generation;
                    clone.text = self.text.clone();
                    clone.sub = 0;
                    let cpid = self.pid();
                    self.running.insert(cpid, clone);
                    self.events.push_back(Event::Run {
                        generation,
                        pid: cpid,
                    });
                }
                Action::Quit { pid } => {
                    self.parked.remove(&pid);
                }
                Action::Kill { pid } => {
                    self.running.remove(&pid);
                }
                Action::StartCold { generation, .. } => {
                    self.cold = generation;
                    let pid = self.pid();
                    let p = Proc {
                        generation,
                        text: self.text.clone(),
                        shipped: vec![],
                        building: vec![],
                        line: 0,
                        sub: 0,
                    };
                    self.running.insert(pid, p);
                    let more = self.sched.started(generation, pid);
                    self.act(more);
                }
                Action::ArmWatchdog { generation } => {
                    let delay = 5 + self.rng.below(30) as u32;
                    self.watchdogs.push((delay, generation));
                }
                Action::Log(_) => {}
            }
        }
    }

    fn snapshot(&mut self, p: &Proc, page: u64, sub: u64) {
        let pid = self.pid();
        self.parked.insert(pid, p.clone());
        let max_read = vec![(FILE, p.line)];
        self.events.push_back(Event::Snap {
            generation: p.generation,
            page,
            sub,
            pid,
            max_read,
        });
    }

    fn pdf(&mut self, pages: Vec<Page>) -> String {
        self.next_dir += 1;
        let dir = format!("d{}", self.next_dir);
        self.pdfs.insert(dir.clone(), pages);
        dir
    }

    /// One TeX process reads one line, shipping a page when it is full.
    fn step_tex(&mut self) {
        let Some(&pid) = self.running.keys().nth(self.rng.below(self.running.len())) else {
            return;
        };
        let mut p = self.running.remove(&pid).expect("picked a running pid");
        if p.line < p.text.len() {
            p.building.push(p.text[p.line]);
            p.line += 1;
        }
        let end = p.line >= p.text.len();
        if p.building.len() == LPP || (end && !p.building.is_empty()) {
            p.shipped.push(std::mem::take(&mut p.building));
            p.sub = 0;
            let page = p.shipped.len() as u64;
            self.snapshot(&p, page, 0);
            if self.rng.chance(30) {
                let dir = self.pdf(p.shipped.clone());
                self.events.push_back(Event::Partial {
                    generation: p.generation,
                    dir,
                });
            }
        } else if !end && self.rng.chance(40) {
            p.sub += 1;
            let (page, sub) = (p.shipped.len() as u64, p.sub);
            self.snapshot(&p, page, sub);
        }
        if end && p.building.is_empty() {
            let dir = self.pdf(p.shipped.clone());
            self.events.push_back(Event::Done {
                generation: p.generation,
                dir,
            });
        } else {
            self.running.insert(pid, p);
        }
    }

    /// Changes, deletes or inserts a line before the final `\end{document}`.
    fn edit(&mut self) {
        let n = self.text.len() - 1;
        let at = self.rng.below(n + 1);
        match self.rng.below(3) {
            0 if at < n => {
                let id = self.new_line();
                self.text[at] = id;
            }
            1 if at < n && n > 2 => {
                self.text.remove(at);
            }
            _ => {
                let id = self.new_line();
                self.text.insert(at, id);
            }
        }
        self.log.push(format!("edit line {}", at + 1));
        let a = self.sched.edit(&FILE, at + 1);
        self.act(a);
    }

    fn deliver_event(&mut self) {
        let Some(ev) = self.events.pop_front() else {
            return;
        };
        self.log.push(format!("event {ev:?}"));
        let (actions, pdf) = self.sched.on_event(ev);
        self.act(actions);
        if let Some(pdf) = pdf {
            self.sse.push_back(pdf);
        }
    }

    fn browser_step(&mut self) {
        match self.rng.below(3) {
            0 => {
                if let Some(pdf) = self.sse.pop_front() {
                    self.viewer.on_message(pdf.generation, pdf.first_changed);
                    self.log.push(format!(
                        "browser: message gen {} {:?} fc {}",
                        pdf.generation, pdf.kind, pdf.first_changed
                    ));
                    // most PDFs load quickly; some are slow enough for newer ones to overtake them
                    let delay = if self.rng.chance(20) {
                        20 + self.rng.below(100)
                    } else {
                        self.rng.below(5)
                    } as u32;
                    self.loading.push((delay, pdf));
                }
            }
            1 => {
                // the visible window: a few consecutive pages, drawn when they need it
                let n = self.viewer.n_pages() as usize;
                if n > 0 {
                    let first = 1 + self.rng.below(n);
                    for page in first..=(first + 2).min(n) {
                        self.draw(page as u64);
                    }
                }
            }
            _ => {
                // a zoom change, now and then
                if self.rng.below(1000) == 0 {
                    self.viewer.invalidate();
                }
            }
        }
        for l in &mut self.loading {
            l.0 = l.0.saturating_sub(1);
        }
        let mut i = 0;
        while i < self.loading.len() {
            if self.loading[i].0 == 0 && self.rng.chance(50) {
                let (_, pdf) = self.loading.swap_remove(i);
                self.load(pdf);
            } else {
                i += 1;
            }
        }
    }

    fn load(&mut self, pdf: Pdf) {
        let pages = self.pdfs[&pdf.dir].clone();
        let before: Vec<_> = (1..=self.viewer.n_pages())
            .map(|page| self.viewer.source(page))
            .collect();
        let used = self
            .viewer
            .on_loaded(pdf.kind, pdf.generation, pages.len() as u64);
        self.log.push(format!(
            "browser: loaded gen {} {:?} {} pages, used {used}",
            pdf.generation,
            pdf.kind,
            pages.len()
        ));
        if used {
            self.docs.insert(pdf.generation, pages);
            self.docs.retain(|g, _| self.viewer.uses(*g));
        }
        for (i, old) in before.into_iter().enumerate() {
            let new = self.viewer.source(i as u64 + 1);
            if let (Some(old), Some(new)) = (old, new) {
                assert!(
                    new.generation >= old.generation,
                    "page {} went back from gen {} to {}",
                    i + 1,
                    old.generation,
                    new.generation
                );
            }
        }
    }

    fn draw(&mut self, page: u64) {
        if !self.viewer.needs_redraw(page) {
            return;
        }
        let src = self
            .viewer
            .source(page)
            .expect("a page needing a redraw has a source");
        let content = self.docs[&src.generation][page as usize - 1].clone();
        self.log.push(format!(
            "browser: draw page {page} from gen {}",
            src.generation
        ));
        self.shown.insert(page, content);
        self.viewer.drawn(page, src.generation);
    }

    fn tick_watchdogs(&mut self) {
        let mut fired = vec![];
        self.watchdogs.retain_mut(|(t, g)| {
            *t = t.saturating_sub(1);
            if *t == 0 {
                fired.push(*g);
            }
            *t > 0
        });
        for g in fired {
            let a = self.sched.on_watchdog(g);
            self.act(a);
        }
    }

    /// A running TeX process dies (crash, out of memory).
    fn crash(&mut self) {
        let Some(&pid) = self.running.keys().nth(self.rng.below(self.running.len())) else {
            return;
        };
        self.running.remove(&pid);
        self.log.push(format!("crash {pid}"));
    }

    /// The server checks that the running processes are alive; the user types on after hearing
    /// that one died. A finished one whose `done` is still in the pipe looks dead too.
    fn check_alive(&mut self) {
        let gone: Vec<Pid> = self
            .sched
            .running()
            .iter()
            .filter(|pid| !self.running.contains_key(pid))
            .copied()
            .collect();
        for pid in gone {
            self.log.push(format!("found dead {pid}"));
            assert!(self.sched.on_dead(pid));
            assert!(!self.sched.busy(), "busy without a process");
            self.edit();
        }
    }

    fn step(&mut self, edits: bool) {
        match self.rng.below(10) {
            // edits come in bursts, as typing does
            0 if edits && self.rng.chance(15) => {
                for _ in 0..1 + self.rng.below(4) {
                    self.edit();
                }
            }
            1 if edits && self.rng.chance(10) && !self.parked.is_empty() => {
                let pid = *self
                    .parked
                    .keys()
                    .nth(self.rng.below(self.parked.len()))
                    .expect("nonempty");
                self.parked.remove(&pid);
                self.dead.push(pid);
            }
            4 if edits && self.rng.chance(3) => self.crash(),
            2..=4 => self.step_tex(),
            5..=6 => self.deliver_event(),
            _ => self.browser_step(),
        }
        self.tick_watchdogs();
        if self.rng.chance(5) {
            self.check_alive();
        }
        assert!(
            self.sched.n_snaps() <= MAX_SNAPS,
            "kept {} snapshots",
            self.sched.n_snaps()
        );
    }

    fn settled(&self) -> bool {
        self.running.is_empty()
            && !self.sched.busy()
            && self.events.is_empty()
            && self.watchdogs.is_empty()
            && self.sse.is_empty()
            && self.loading.is_empty()
    }
}

fn run(seed: u64) -> Result<(), String> {
    let mut w = World::new(seed);
    let a = w.sched.cold(None);
    w.act(a);
    let n_steps = 100 + w.rng.below(3000);
    for _ in 0..n_steps {
        w.step(true);
    }
    for _ in 0..200_000 {
        if w.settled() {
            break;
        }
        w.step(false);
    }
    if !w.settled() {
        return Err(format!(
            "never settled: {} running, {} events, {} watchdogs, gen {}, busy {}",
            w.running.len(),
            w.events.len(),
            w.watchdogs.len(),
            w.sched.generation(),
            w.sched.busy()
        ));
    }
    let want = layout(&w.text);
    let done = w
        .docs
        .get(&w.sched.generation())
        .cloned()
        .unwrap_or_default();
    if w.viewer.done.map(|d| d.generation) != Some(w.sched.generation()) || done != want {
        return Err(format!(
            "newest PDF in viewer {:?} (gen {}) is not the text's layout {want:?}",
            done,
            w.sched.generation()
        ));
    }
    for page in 1..=w.viewer.n_pages() {
        w.draw(page);
    }
    if w.viewer.n_pages() != want.len() as u64 {
        return Err(format!(
            "viewer lays out {} pages, want {}",
            w.viewer.n_pages(),
            want.len()
        ));
    }
    for (i, p) in want.iter().enumerate() {
        let page = i as u64 + 1;
        if w.shown.get(&page) != Some(p) {
            if std::env::var("SIM_SEED").is_ok() {
                eprintln!("{}", w.log.join("\n"));
            }
            return Err(format!(
                "page {page} shows {:?}, want {p:?}",
                w.shown.get(&page)
            ));
        }
    }
    if w.sched.generation() == w.cold
        && let Some(p) = w.parked.values().find(|p| p.generation < w.cold)
    {
        return Err(format!(
            "a snapshot of gen {} outlives the complete cold gen {}",
            p.generation, w.cold
        ));
    }
    let mut tracked = w.sched.snap_pids();
    tracked.retain(|p| !w.dead.contains(p));
    tracked.sort();
    let parked: Vec<Pid> = w.parked.keys().copied().collect();
    if tracked != parked {
        return Err(format!(
            "leaked or lost snapshots: scheduler {tracked:?}, alive {parked:?}"
        ));
    }
    let a = w.sched.close();
    w.act(a);
    if !w.parked.is_empty() || !w.running.is_empty() {
        return Err("processes left after close".into());
    }
    Ok(())
}

#[test]
fn simulate() {
    if let Ok(s) = std::env::var("SIM_SEED") {
        let seed: u64 = s.parse().expect("SIM_SEED is a number");
        if let Err(e) = run(seed) {
            panic!("seed {seed}: {e}");
        }
        return;
    }
    let runs: u64 = std::env::var("SIM_RUNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3000);
    std::panic::set_hook(Box::new(|_| {}));
    let failed: Vec<(u64, String)> = (0..runs)
        .filter_map(|s| match std::panic::catch_unwind(|| run(s)) {
            Ok(r) => r.err().map(|e| (s, e)),
            Err(p) => Some((
                s,
                p.downcast_ref::<String>()
                    .cloned()
                    .unwrap_or_else(|| format!("{:?}", p.downcast_ref::<&str>())),
            )),
        })
        .collect();
    let _ = std::panic::take_hook();
    let mut kinds: BTreeMap<String, (usize, u64)> = BTreeMap::new();
    for (s, e) in &failed {
        let k = kinds
            .entry(e.split([':', '(']).next().unwrap_or("").to_string())
            .or_insert((0, *s));
        k.0 += 1;
    }
    for (k, (n, s)) in &kinds {
        eprintln!("{n} runs: {k} (e.g. seed {s})");
    }
    assert!(
        failed.is_empty(),
        "{} of {runs} runs failed; first: seed {} {}",
        failed.len(),
        failed[0].0,
        failed[0].1
    );
}
