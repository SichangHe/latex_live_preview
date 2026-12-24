//! Simulation tests of the server's policies (`ltxp_core::policy`): event-line parsing under
//! random and malformed input; reruns for cross-references converging without looping; and
//! disk changes neither getting lost nor feeding back into endless rebuilds. `SIM_RUNS` sets runs per test.
use ltxp_core::policy::{
    Deferred, DiskChange, RawEvent, Rerun, disk_change, parse_event_line, rerun_decision,
};
use ltxp_core::sched::Event;

const MAX_RERUNS: u32 = 5;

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

fn runs() -> u64 {
    std::env::var("SIM_RUNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20000)
}

/// An event line as `engine/driver.lua` writes it.
fn format(ev: &Event<String>) -> String {
    match ev {
        Event::Snap {
            generation,
            page,
            sub,
            pid,
            max_read,
        } => {
            let mr: Vec<String> = max_read.iter().map(|(f, n)| format!("{f}:{n}")).collect();
            format!("{generation} snap {page} {sub} {pid} {}", mr.join("\t"))
        }
        Event::Run { generation, pid } => format!("{generation} run 3 {pid}"),
        Event::Partial { generation, dir } => format!("{generation} partial 4 {dir}"),
        Event::Done { generation, dir } => format!("{generation} done {dir}"),
    }
}

fn path(r: &mut Rng) -> String {
    let parts = [
        "a", "/proj", "main.tex", "sec tion", "a:b", "ü", "x.y", "../up", "/tmp/r 1",
    ];
    (1..=1 + r.below(3))
        .map(|_| parts[r.below(parts.len())])
        .collect::<Vec<_>>()
        .join("/")
}

fn event(r: &mut Rng) -> Event<String> {
    let generation = r.next() % 1000;
    match r.below(4) {
        0 => Event::Snap {
            generation,
            page: r.next() % 500,
            sub: r.next() % 9,
            pid: (r.next() % 100_000) as i32,
            max_read: (0..r.below(4))
                .map(|_| (path(r), r.below(10_000)))
                .collect(),
        },
        1 => Event::Run {
            generation,
            pid: (r.next() % 100_000) as i32,
        },
        2 => Event::Partial {
            generation,
            dir: format!("/dev/shm/ltxp-1/g{generation}p{}", r.below(50)),
        },
        _ => Event::Done {
            generation,
            dir: format!("/dev/shm/ltxp-1/g{generation}"),
        },
    }
}

#[test]
fn parse_roundtrip_and_garbage() {
    let mut r = Rng(0x1234_5678_9abc_def1);
    for _ in 0..runs() {
        let ev = event(&mut r);
        let line = format(&ev);
        assert_eq!(
            parse_event_line(&line),
            Some(RawEvent::Event(ev)),
            "line {line:?}"
        );
        // a line cut anywhere, or with bytes flipped, parses to something or nothing, never panics
        let cut: String = line
            .chars()
            .take(r.below(line.chars().count() + 1))
            .collect();
        let _ = parse_event_line(&cut);
        let mut bytes = line.into_bytes();
        for _ in 0..1 + r.below(3) {
            let i = r.below(bytes.len());
            bytes[i] = (r.next() % 128) as u8;
        }
        let _ = parse_event_line(&String::from_utf8_lossy(&bytes));
    }
}

/// A document whose aux files settle after `settle_after` runs (e.g. a table of contents with
/// page numbers), with user edits now and then. Each run's PDF must eventually be built from
/// settled aux files, unless it needs more runs than the cap, and auto reruns never exceed the
/// cap in a row.
#[test]
fn reruns_converge_and_stop() {
    let mut r = Rng(0x0dd5_eed5_0f00_ba11);
    for seed in 0..runs() {
        let settle_after = 1 + r.below(8) as u32;
        let needs_bib = r.chance(40);
        // runs since the last user change; aux is settled once this reaches `settle_after`
        let (mut runs_since_change, mut auto, mut total) = (1u32, 0u32, 0u32);
        let mut edits_left = r.below(4);
        loop {
            total += 1;
            assert!(total < 1000, "seed {seed}: never stopped");
            let aux_changed = runs_since_change < settle_after;
            let force = false;
            match rerun_decision(aux_changed, force, auto, MAX_RERUNS, needs_bib) {
                Rerun::No => {
                    if edits_left > 0 && r.chance(50) {
                        edits_left -= 1;
                        auto = 0;
                        runs_since_change = 1;
                        continue;
                    }
                    break;
                }
                Rerun::BibThenCold if !needs_bib => {
                    panic!("seed {seed}: bib run without a bibliography")
                }
                Rerun::Cold if needs_bib => panic!("seed {seed}: bibliography skipped"),
                _ => {
                    auto += 1;
                    runs_since_change += 1;
                    assert!(auto <= MAX_RERUNS, "seed {seed}: {auto} reruns in a row");
                }
            }
        }
        if settle_after <= MAX_RERUNS + 1 {
            assert!(
                runs_since_change >= settle_after,
                "seed {seed}: stopped before aux settled"
            );
        }
    }
}

/// A tool TeX runs rewrites its output differently during every run while the user changes a
/// figure, mostly during runs, over hours: the last build has the user's last figure, and the
/// tool's rebuilds come ever further apart.
#[test]
fn disk_changes_do_not_loop_nor_get_lost() {
    const FIGURE: u8 = 0;
    const TOOL_OUTPUT: u8 = 1;
    /// seconds simulated per run of the test
    const DURATION_S: u32 = 20_000;
    let mut r = Rng(0xfeed_beef_cafe_f00d);
    for seed in 0..runs() / 100 {
        let has_tool = r.chance(50);
        let n_changes = r.below(20) as u32;
        let (mut figure, mut built, mut builds) = (0u32, 0u32, 1u32);
        let mut deferred = Deferred::default();
        // (due second, file)
        let mut timers: Vec<(u32, u8)> = vec![];
        let mut busy = true;
        // the user stops early enough for any delay to pass
        for now in 0..DURATION_S {
            let mut apply = vec![];
            if figure < n_changes && now < DURATION_S / 2 && r.chance(40) {
                figure += 1;
                match disk_change(false, true, false, busy, false, 0) {
                    DiskChange::Later => deferred.note(FIGURE),
                    DiskChange::Cold => apply.push(FIGURE),
                    c => panic!("seed {seed}: user change gave {c:?}"),
                }
            }
            if busy && r.chance(40) {
                if has_tool {
                    let c = disk_change(false, true, false, true, false, 0);
                    assert_eq!(c, DiskChange::Later, "seed {seed}");
                    deferred.note(TOOL_OUTPUT);
                }
                busy = false;
                for (file, delay_s) in deferred.after_run() {
                    match delay_s {
                        0 => apply.push(file),
                        _ => timers.push((now + delay_s, file)),
                    }
                }
            }
            for (_, file) in timers.extract_if(.., |(due, _)| *due <= now) {
                deferred.retry_due(&file);
                if busy {
                    deferred.note(file);
                } else {
                    apply.push(file);
                }
            }
            assert!(timers.len() <= 2, "seed {seed}: timers pile up: {timers:?}");
            // only content that differs from what the last build saw starts one
            if apply.iter().any(|&f| f == TOOL_OUTPUT || built != figure) {
                (busy, built, builds) = (true, figure, builds + 1);
            }
        }
        assert_eq!(built, figure, "seed {seed}: the figure change was lost");
        // at most: the user's changes, 14 doublings, then hourly
        let limit = 2 * n_changes + 14 + DURATION_S / 3600 + 4;
        assert!(builds <= limit, "seed {seed}: rebuilt {builds} times");
    }
}
