//! LuaLaTeX generations and their snapshots; see `docs/engine.md`.
use crate::Msg;
use std::collections::HashMap;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{FileExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Sender;
use std::time::Duration;

/// Files a run writes that are not inputs of the next run.
const NOT_SEED: [&str; 3] = ["main.pdf", "main.synctex", "main.log"];
/// No `run` event within this after `go` means the snapshot is dead.
const WATCHDOG: Duration = Duration::from_secs(3);
const DRIVER: &str = include_str!("../../engine/driver.lua");

use ltxp_core::policy::{RawEvent, parse_event_line};
pub use ltxp_core::sched::Kind;
use ltxp_core::sched::{Action, Event, Scheduler};

/// A complete PDF of generation `generation`: pages before `first_changed` equal the last
/// delivered done PDF's; `seed` hashes the aux files its lineage started from.
#[derive(Clone, Debug)]
pub struct Pdf {
    pub generation: u64,
    pub kind: Kind,
    pub first_changed: u64,
    pub dir: PathBuf,
    pub seed: u64,
}

#[test]
fn late_cancel_after_reap_ignores_reused_number() -> std::io::Result<()> {
    let (dir, lock) = crate::run_dir::create(&std::env::temp_dir())?;
    let mut engine = Engine::new(
        PathBuf::new(),
        dir,
        lock,
        PathBuf::new(),
        std::sync::mpsc::channel().0,
    )?;
    let old = Command::new("true").spawn()?;
    let pid = old.id() as i32;
    engine.sched.started(engine.generation(), pid);
    engine.active = Some(Worker::Cold(old));
    let start = std::time::Instant::now();
    while engine.gone() != [pid] {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::yield_now();
    }
    engine.cancel();
    assert!(engine.active.is_none());
    // Model the old number having been assigned to an unrelated child.
    let mut other = Command::new("cat").stdin(Stdio::piped()).spawn()?;
    engine.act(vec![Action::Kill {
        pid: other.id() as i32,
    }]);
    let status = other.wait()?;
    engine.close();
    assert!(status.success());
    Ok(())
}

#[test]
fn retry_partial_cleanup() -> std::io::Result<()> {
    if unsafe { libc::geteuid() } == 0 {
        return Ok(());
    }
    let parent = std::env::temp_dir().join(format!("ltxp-retry-{}", std::process::id()));
    fs::create_dir(&parent)?;
    let (dir, lock) = crate::run_dir::create(&parent)?;
    let mut engine = Engine::new(
        PathBuf::new(),
        dir.clone(),
        lock,
        PathBuf::new(),
        std::sync::mpsc::channel().0,
    )?;
    let blocked = dir.join("blocked");
    fs::create_dir(&blocked)?;
    fs::write(blocked.join("file"), "keep")?;
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0))?;
    engine.close();
    drop(engine);
    assert!(blocked.exists());
    crate::run_dir::wait_for_release(&dir)?;
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o700))?;
    let next = crate::run_dir::create(&parent)?;
    let recovered = !dir.exists();
    drop(next);
    fs::remove_dir_all(parent)?;
    assert!(recovered);
    Ok(())
}

#[test]
fn guard_leads_its_own_group() -> std::io::Result<()> {
    let (dir, lock) = crate::run_dir::create(&std::env::temp_dir())?;
    let mut engine = Engine::new(
        PathBuf::new(),
        dir.clone(),
        lock,
        PathBuf::new(),
        std::sync::mpsc::channel().0,
    )?;
    let guard = engine.guard.id() as i32;
    let group = engine.process_group();
    engine.close();
    assert!(!dir.exists());
    assert_eq!(guard, group);
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(engine.guard.wait()?.signal(), Some(libc::SIGKILL));
    Ok(())
}

/// Runs TeX processes as `ltxp_core::sched::Scheduler` decides.
/// Heavy: keeps about 1 sleeping process per page, about 4 MB each; see `resource_usage.md`.
pub struct Engine {
    main_tex: PathBuf,
    run_dir: PathBuf,
    native: PathBuf,
    tx: Sender<Msg>,
    sched: Scheduler<PathBuf>,
    /// Leads the process group shared by all TeX generations and their forks.
    guard: Child,
    cleanup: Child,
    keep_run: Option<std::io::PipeWriter>,
    _lock: fs::File,
    active: Option<Worker>,
    /// the process of the latest cold gen, and what it printed to stderr
    last_cold: Option<(i32, fs::File)>,
    /// canonical path of each raw path TeX reported
    canonical: HashMap<String, PathBuf>,
    new_inputs: Vec<PathBuf>,
}

/// The aux files (`.aux`, `.bbl`, `.toc`, ...) under `dir`, as sorted relative paths: `\include`
/// writes them into sub-folders.
fn seed_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = vec![];
    let mut folders = vec![PathBuf::new()];
    while let Some(folder) = folders.pop() {
        for e in fs::read_dir(dir.join(&folder))
            .into_iter()
            .flatten()
            .flatten()
        {
            let file = folder.join(e.file_name());
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                folders.push(file);
            } else if !NOT_SEED.iter().any(|s| file.as_os_str() == *s) {
                files.push(file);
            }
        }
    }
    files.sort();
    files
}

/// Hash of the aux files in `dir`.
pub fn seed_sig(dir: &Path) -> u64 {
    let mut h = DefaultHasher::new();
    for n in seed_files(dir) {
        n.hash(&mut h);
        fs::read(dir.join(n)).unwrap_or_default().hash(&mut h);
    }
    h.finish()
}

enum Worker {
    Cold(Child),
    Clone { parent: i32, retired: bool },
}

impl Engine {
    /// Prepares `run_dir` (event FIFO, shadow dir, driver) and starts reading events into `tx`.
    pub fn new(
        main_tex: PathBuf,
        run_dir: PathBuf,
        lock: fs::File,
        native: PathBuf,
        tx: Sender<Msg>,
    ) -> std::io::Result<Self> {
        fs::create_dir_all(run_dir.join("shadow"))?;
        fs::write(run_dir.join("driver.lua"), DRIVER)?;
        let ev = run_dir.join("ev");
        let c = std::ffi::CString::new(ev.as_os_str().as_encoded_bytes())
            .map_err(std::io::Error::other)?;
        if unsafe { libc::mkfifo(c.as_ptr(), 0o600) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let f = fs::OpenOptions::new().read(true).write(true).open(&ev)?;
        let etx = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(f).lines().map_while(Result::ok) {
                if etx.send(Msg::Ev(line)).is_err() {
                    return;
                }
            }
        });
        let max_snaps = std::env::var("LTXP_MAX_SNAPS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(400);
        // Group 0 always means the caller's own group, even after a delayed EOF.
        // Cleanup waits for both the server and the group leader to close the pipe.
        let (reader, writer) = std::io::pipe()?;
        let guard = Command::new("sh")
            .args(["-c", "read -r unused; kill -KILL 0", "ltxp-guard"])
            .stdin(Stdio::piped())
            .stdout(writer.try_clone()?)
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        let cleanup = Command::new("sh")
            .args([
                "-c",
                r#"read -r unused; [ . -ef "$1" ] && rm -rf -- "$1" && rm -f -- "$2""#,
                "ltxp-cleanup",
            ])
            .arg(&run_dir)
            .arg(crate::run_dir::marker(&run_dir))
            .current_dir(&run_dir)
            .stdin(reader)
            .stdout(lock.try_clone()?)
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        Ok(Self {
            main_tex,
            run_dir,
            native,
            tx,
            sched: Scheduler::new(max_snaps),
            guard,
            cleanup,
            keep_run: Some(writer),
            _lock: lock,
            active: None,
            last_cold: None,
            canonical: HashMap::new(),
            new_inputs: vec![],
        })
    }

    fn process_group(&self) -> i32 {
        self.guard.id() as i32
    }

    /// Stop direct children even if both helpers die while a tool is starting.
    pub fn tool(&self, name: &str) -> Command {
        let mut cmd = Command::new(name);
        cmd.process_group(self.process_group());
        #[cfg(target_os = "linux")]
        {
            let server = std::process::id() as i32;
            // Only system calls between fork and exec. Check for death before prctl too.
            unsafe {
                cmd.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::getppid() != server {
                        libc::_exit(1);
                    }
                    Ok(())
                });
            }
        }
        cmd
    }

    pub fn generation(&self) -> u64 {
        self.sched.generation()
    }

    /// Whether TeX reads `file`, per the snapshots.
    pub fn reads(&self, file: &Path) -> bool {
        self.sched.reads(&file.to_path_buf())
    }

    /// The processes compiling now that no longer exist.
    pub fn gone(&mut self) -> Vec<i32> {
        if let Some(Worker::Cold(child)) = &mut self.active {
            let exited = matches!(child.try_wait(), Ok(Some(_)));
            return self
                .sched
                .running()
                .iter()
                .copied()
                .filter(|_| exited)
                .collect();
        }
        // SAFETY: signal 0 only asks whether the process exists
        #[expect(clippy::disallowed_methods, reason = "signal 0; only ESRCH counts")]
        let gone = |pid| {
            let failed = unsafe { libc::kill(pid, 0) } != 0;
            failed
                // not merely forbidden to signal it, as in a sandbox
                && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        };
        let running = self.sched.running().iter();
        running.copied().filter(|&pid| gone(pid)).collect()
    }

    /// See `Scheduler::on_dead`.
    pub fn on_dead(&mut self, pid: i32) -> bool {
        self.sched.on_dead(pid)
    }

    /// A file without a name: with one, the document could put a link to a private file there.
    fn nameless_file(&self) -> std::io::Result<fs::File> {
        let path = self.run_dir.join("stderr");
        let _ = fs::remove_file(&path);
        let mut options = fs::OpenOptions::new();
        let f = options
            .read(true)
            .append(true)
            .create_new(true)
            .open(&path)?;
        fs::remove_file(path)?;
        Ok(f)
    }

    /// The last line that the dead process `pid` printed outside its log, e.g. why it cannot
    /// start; nothing if it was forked from another, whose lines are mixed with its own.
    pub fn last_words(&self, pid: i32) -> Option<String> {
        let (_, f) = self.last_cold.as_ref().filter(|(p, _)| *p == pid)?;
        // only the end: the document can print without end
        let mut said = [0; 2000];
        let start = f.metadata().ok()?.len().saturating_sub(said.len() as u64);
        let n = f.read_at(&mut said, start).ok()?;
        let said = String::from_utf8_lossy(&said[..n]);
        let line = said.lines().map(str::trim).rfind(|l| !l.is_empty())?;
        Some(line.chars().take(300).collect())
    }

    /// A generation is compiling.
    pub fn busy(&self) -> bool {
        self.sched.busy()
    }

    /// Input files first reported since the last call.
    pub fn take_new_inputs(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.new_inputs)
    }

    fn tell_snap(&self, pid: i32, cmd: &str) {
        let fifo = self.run_dir.join(format!("snap-{pid}"));
        if let Ok(mut f) = fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&fifo)
        {
            let _ = writeln!(f, "{cmd}");
        }
        if cmd == "quit" {
            let _ = fs::remove_file(fifo);
        }
    }

    /// Cancel before dispatching a new generation, even if the old clone
    /// has not reported its PID yet. Only the parent can signal a child.
    fn cancel(&mut self) {
        match self.active.take() {
            Some(Worker::Cold(mut child)) => {
                if matches!(child.try_wait(), Ok(None)) {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            Some(Worker::Clone { parent, retired }) => {
                self.tell_snap(parent, if retired { "quit" } else { "cancel" });
            }
            None => {}
        }
    }

    /// Carries out the scheduler's decisions.
    fn act(&mut self, actions: Vec<Action>) {
        for a in actions {
            match a {
                Action::Go { pid, generation } => {
                    self.cancel();
                    self.active = Some(Worker::Clone {
                        parent: pid,
                        retired: false,
                    });
                    self.tell_snap(pid, &format!("go {generation}"));
                }
                Action::Quit { pid } => match &mut self.active {
                    // A snapshot can be evicted while its clone is still rendering.
                    Some(Worker::Clone { parent, retired }) if *parent == pid => *retired = true,
                    _ => self.tell_snap(pid, "quit"),
                },
                // A stale Run event can name an already reused PID.
                Action::Kill { .. } => {}
                Action::StartCold {
                    generation,
                    seed_dir,
                } => {
                    self.cancel();
                    self.start(generation, seed_dir.as_deref().map(Path::new));
                }
                Action::ArmWatchdog { generation } => {
                    let tx = self.tx.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(WATCHDOG);
                        let _ = tx.send(Msg::Watchdog(generation));
                    });
                }
                Action::Log(m) => crate::log(&m),
            }
        }
    }

    /// Compiles from scratch, starting from the aux files in `seed_dir` if given. Existing
    /// snapshots stay usable until the new run replaces them.
    /// Heavy: typesets the whole document on 1 core, in the background.
    pub fn cold(&mut self, seed_dir: Option<&Path>) {
        let seed = seed_dir.map(|d| (d.to_string_lossy().into_owned(), seed_sig(d)));
        let a = self.sched.cold(seed);
        self.act(a);
    }

    /// Starts a fresh TeX process for `generation`.
    fn start(&mut self, generation: u64, seed_dir: Option<&Path>) {
        let dir = self.run_dir.join(format!("g{generation}"));
        if let Err(e) = fs::create_dir(&dir) {
            return crate::log(&format!("gen {generation}: {e}"));
        }
        for (seed, file) in seed_dir
            .into_iter()
            .flat_map(|d| seed_files(d).into_iter().map(move |f| (d, f)))
        {
            let to = dir.join(&file);
            let _ = to.parent().map(fs::create_dir_all);
            if fs::copy(seed.join(file), &to).is_ok() {
                // a shared large file is read-only; this copy is this run's own
                let _ = fs::set_permissions(to, fs::Permissions::from_mode(0o644));
            }
        }
        let project = self.main_tex.parent().unwrap_or(Path::new("/"));
        // Inputs: aux files in the output dir first, then the project, then the usual paths.
        let texinputs = format!(
            ".:{}:{}",
            project.display(),
            std::env::var("TEXINPUTS").unwrap_or_default()
        );
        let said = self.nameless_file().ok();
        let stderr = said.as_ref().and_then(|f| f.try_clone().ok());
        let spawned = self
            .tool("lualatex")
            .args([
                "--shell-escape",
                "-synctex=-1",
                "-interaction=nonstopmode",
                "-file-line-error",
                "-jobname=main",
                r#"\directlua{dofile(os.getenv("LTXP_DRIVER"))}"#,
            ])
            .current_dir(&dir)
            .env("TEXINPUTS", texinputs)
            // unwrapped log lines, which `-file-line-error` messages are read from
            .env("max_print_line", "10000")
            .env("LTXP_PROJECT", project)
            .env("LTXP_NATIVE", &self.native)
            .env("LTXP_EVENTS", self.run_dir.join("ev"))
            .env("LTXP_RUN", &self.run_dir)
            .env("LTXP_SHADOW", self.run_dir.join("shadow"))
            .env("LTXP_DRIVER", self.run_dir.join("driver.lua"))
            .env("LTXP_MAIN", &self.main_tex)
            .env("LTXP_GEN", generation.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(stderr.map_or_else(Stdio::null, Stdio::from))
            .spawn();
        match spawned {
            Ok(child) => {
                let pid = child.id() as i32;
                self.last_cold = said.map(|f| (pid, f));
                self.active = Some(Worker::Cold(child));
                crate::log(&format!("gen {generation}: cold start"));
                let a = self.sched.started(generation, pid);
                self.act(a);
            }
            Err(e) => crate::log(&format!("gen {generation}: cannot start lualatex: {e}")),
        }
    }

    // Long documents must stay fast: only what follows a change is compiled again.
    /// Recompiles after `file` changed from 1-based `line` on.
    /// Costs 1 core, in the background, for all pages from the change to the end; a change
    /// before the first snapshot costs as much as `cold`.
    pub fn edit(&mut self, file: &Path, line: usize) {
        let a = self.sched.edit(&file.to_path_buf(), line);
        self.act(a);
    }

    pub fn on_watchdog(&mut self, generation: u64) {
        let a = self.sched.on_watchdog(generation);
        self.act(a);
    }

    fn shadow_path(&self, file: &Path) -> PathBuf {
        self.run_dir
            .join("shadow")
            .join(file.strip_prefix("/").unwrap_or(file))
    }

    /// Mirrors an unsaved editor buffer so TeX reads it instead of the file on disk.
    pub fn write_shadow(&self, file: &Path, text: &str) {
        let p = self.shadow_path(file);
        if let Some(d) = p.parent() {
            let _ = fs::create_dir_all(d);
        }
        let _ = fs::write(p, text);
    }

    pub fn drop_shadow(&self, file: &Path) {
        let _ = fs::remove_file(self.shadow_path(file));
    }

    fn canonical(&mut self, name: &str) -> PathBuf {
        if let Some(p) = self.canonical.get(name) {
            return p.clone();
        }
        let p = fs::canonicalize(name).unwrap_or_else(|_| PathBuf::from(name));
        self.canonical.insert(name.into(), p.clone());
        if !p.starts_with(&self.run_dir) {
            self.new_inputs.push(p.clone());
        }
        p
    }

    /// Handles one driver event line `GEN KIND ...`; returns a PDF that became complete.
    pub fn on_event(&mut self, line: &str) -> Option<Pdf> {
        let ev = self.parse_event(line)?;
        let (a, pdf) = self.sched.on_event(ev);
        self.act(a);
        pdf.map(|p| Pdf {
            generation: p.generation,
            kind: p.kind,
            first_changed: p.first_changed,
            dir: p.dir.into(),
            seed: p.seed,
        })
    }

    fn parse_event(&mut self, line: &str) -> Option<Event<PathBuf>> {
        Some(match parse_event_line(line)? {
            RawEvent::Error { generation, msg } => {
                crate::log(&format!("gen {generation} error: {msg}"));
                return None;
            }
            RawEvent::Event(Event::Snap {
                generation,
                page,
                sub,
                pid,
                max_read,
            }) => {
                let read: Vec<(PathBuf, usize)> = max_read
                    .into_iter()
                    .map(|(f, n)| (self.canonical(&f), n))
                    .collect();
                let max_read = read
                    .into_iter()
                    .filter(|(f, _)| !f.starts_with(&self.run_dir))
                    .collect();
                Event::Snap {
                    generation,
                    page,
                    sub,
                    pid,
                    max_read,
                }
            }
            RawEvent::Event(Event::Run { generation, pid }) => Event::Run { generation, pid },
            RawEvent::Event(Event::Partial { generation, dir }) => {
                Event::Partial { generation, dir }
            }
            RawEvent::Event(Event::Done { generation, dir }) => Event::Done { generation, dir },
        })
    }

    /// Kills every process this engine started, directly or by forking.
    pub fn close(&mut self) {
        self.sched.close();
        self.cancel();
        let _ = self.guard.wait();
        self.keep_run.take();
        if !self.cleanup.wait().is_ok_and(|status| status.success()) {
            crate::log(&format!(
                "cleanup failed for {}, will retry on next start",
                self.run_dir.display()
            ));
        }
    }
}
