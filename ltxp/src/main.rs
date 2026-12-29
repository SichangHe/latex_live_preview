// 🧑 "Layout using. Latex engine, but display using a web browser. Doing some sort of. Language server or editor plugin. Ideally, mainly language server."
//! `ltxp`: instant LaTeX preview language server with a browser viewer; see `docs/index.md`.
//! One actor thread (`Server`) owns all state; stdin, the engine's event FIFO, HTTP
//! connections, inotify, timers and SyncTeX workers send it `Msg`s.
mod engine;
mod http;
mod lsp;
mod run_dir;
mod sandbox;
mod sync;
mod uninstall;
mod watch;

use engine::{Engine, Kind, Pdf, seed_sig};
use ltxp_core::policy::{
    Bib, Deferred, DiskChange, Rerun, bib_tool, disk_change, first_diff_line, rerun_decision,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant, SystemTime};

/// Like latexmk's default `$max_repeat`; reruns stop earlier once aux files are stable.
const MAX_AUTO_RERUNS: u32 = 5;
/// How many parent folders to search for the main file of a sub-file.
const MAIN_SEARCH_UP: usize = 4;
/// Stop the main-file search after this many `.tex` files.
const MAIN_SEARCH_FILES: usize = 2000;
const GC_INTERVAL: Duration = Duration::from_secs(10);
/// How often to check for dead TeX processes and old run dirs.
const TICK: Duration = Duration::from_secs(1);
/// How long after a run its tools' writes may still show: two polls of the watcher and some.
const RUN_TAIL: Duration = Duration::from_millis(700);
/// A bibtex/biber still running after this is taken to hang.
const BIB_LIMIT: Duration = Duration::from_secs(120);
/// Extensions of files whose change on disk recompiles.
const WATCHED_EXTS: [&str; 20] = [
    "tex", "sty", "cls", "clo", "cfg", "def", "fd", "lua", "bib", "bst", "bbx", "cbx", "png",
    "jpg", "jpeg", "pdf", "eps", "svg", "csv", "tikz",
];
const USAGE: &str = "ltxp: instant LaTeX preview in the browser

usage:
  ltxp            run as a language server on stdin/stdout (for editors)
  ltxp FILE.tex   preview the paper FILE.tex belongs to without an editor, recompiling on
                  file changes
  ltxp uninstall [--yes]   remove everything the installer set up (asks first)
  ltxp --version

env: LTXP_PORT (viewer port, default random), LTXP_MAX_SNAPS (default 400)

cost of a preview (measured on Linux with a plain 122-page text; packages and figures add to it):
  processes  about 1 sleeping lualatex per page, at most about LTXP_MAX_SNAPS, plus 2 helpers
  memory     0.4 GB, plus 0.1 GB of files in /dev/shm; a 1-page paper takes 0.1 GB,
             a 6-page paper in the ACM template 2.7 GB (0.75 GB with LTXP_MAX_SNAPS=10),
             a 460-page book up to 3.6 GiB
  CPU        1 to 2 cores while LaTeX runs: 5 s to open, then 0.2 s for an edit near the end and 2 s
             for one in the middle, since all later pages are redone; almost none when idle
  disk       hardly any writes; looks up the project's files every 0.3 s";

pub enum Msg {
    Lsp(Value),
    Quit,
    /// an event line, and the `Engine::id` it belongs to
    Ev(u64, String),
    Sse(TcpStream),
    Click(Value),
    /// a project file appeared or changed on disk
    Fs(PathBuf),
    Tick,
    Watchdog(u64),
    /// this compiling TeX process was gone a moment ago
    Gone(i32),
    /// generation `u64` finished a moment ago
    RunEnded(u64),
    /// the delay for a file that keeps changing during runs is over
    Retry(PathBuf),
    /// `Engine::id`, generation, run's folder
    BibDone(u64, u64, PathBuf),
    Jump(PathBuf, usize, usize),
    Reveal(u64, Value),
    /// A web guest's click; the source position goes back to that guest alone.
    Locate(Value, TcpStream),
    /// A web guest's cursor; the spot in the PDF goes back to that guest alone.
    Find(Value, TcpStream),
}

/// What must happen outside the lock, on a thread started before it.
enum Outside {
    Open(String),
    /// Makes a run dir under this folder.
    Start(PathBuf, Sender<std::io::Result<run_dir::Run>>),
}

fn outside() -> Sender<Outside> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for ask in rx {
            match ask {
                Outside::Open(url) => {
                    let opener = if cfg!(target_os = "macos") {
                        "open"
                    } else {
                        "xdg-open"
                    };
                    let _ = Command::new(opener)
                        .arg(&url)
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn();
                }
                Outside::Start(base, started) => {
                    let _ = started.send(run_dir::Run::start(&base));
                }
            }
        }
    });
    tx
}

pub fn log(m: &str) {
    // Parts come from the document or a guest; escape codes could take over the terminal.
    let m = m.replace(|c: char| c.is_control() && c != '\n' && c != '\t', " ");
    eprintln!("[ltxp] {m}");
}

/// Stops the bibliography tool on timeout or when its project closes.
fn wait_or_kill(mut child: Child, limit: Duration, stop: Receiver<()>) {
    let start = Instant::now();
    while let Ok(None) = child.try_wait() {
        if start.elapsed() > limit {
            log(&format!(
                "killing a bibtex/biber that runs for over {limit:?}"
            ));
        } else if stop.recv_timeout(Duration::from_millis(50)) == Err(RecvTimeoutError::Timeout) {
            continue;
        }
        let _ = child.kill();
        let _ = child.wait();
        return;
    }
}

fn main() {
    // Children must stay waitable even if the invoking editor ignored SIGCHLD.
    unsafe { libc::signal(libc::SIGCHLD, libc::SIG_DFL) };
    let arg = std::env::args().nth(1);
    match arg.as_deref() {
        Some("--version" | "-V") => return println!("ltxp {}", env!("CARGO_PKG_VERSION")),
        Some("--help" | "-h") => return println!("{USAGE}"),
        Some("uninstall") => {
            let yes = std::env::args()
                .nth(2)
                .is_some_and(|a| a == "--yes" || a == "-y");
            std::process::exit(uninstall::uninstall(yes));
        }
        _ => {}
    }
    let Some(native) = find_native() else {
        fail(&format!(
            "cannot find {NATIVE} next to the ltxp binary; set LTXP_NATIVE"
        ));
    };
    let (tx, rx) = channel();
    handle_signals(tx.clone());
    let lsp_mode = arg.is_none();
    if lsp_mode {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut stdin = std::io::stdin().lock();
            while let Some(v) = lsp::read(&mut stdin) {
                if tx.send(Msg::Lsp(v)).is_err() {
                    return;
                }
            }
            let _ = tx.send(Msg::Quit);
        });
    }
    let ttx = tx.clone();
    std::thread::spawn(move || {
        while ttx.send(Msg::Tick).is_ok() {
            std::thread::sleep(TICK);
        }
    });
    let mut srv = Server {
        cursor: None,
        first: None,
        open_browser: true,
        tx,
        lsp: lsp_mode,
        native,
        docs: HashMap::new(),
        project: None,
        next_id: 1,
        reveal_seq: 0,
        outside: outside(),
        locked: None,
        shared: vec![],
        inside: sandbox::Inside::default(),
        refused: None,
        early_reveal: None,
    };
    if let Some(f) = arg {
        srv.start_project(main_of_arg(&f).unwrap_or_else(|e| fail(&e)));
        if srv.project.is_none() {
            // `start_project` said why.
            std::process::exit(1);
        }
    }
    for msg in rx {
        // A bug must not orphan the TeX processes: log it and keep serving.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| srv.handle(msg)));
        if r.is_err() {
            log("internal error while handling a message; continuing");
        }
    }
}

/// Logs `why` and exits with an error status.
fn fail(why: &str) -> ! {
    log(why);
    std::process::exit(1);
}

/// The main file to preview for `ltxp FILE`: found from `file` as from a file open in an editor,
/// else `file` itself.
fn main_of_arg(file: &str) -> Result<PathBuf, String> {
    let given = std::fs::canonicalize(file)
        .ok()
        .filter(|p| p.is_file())
        .ok_or_else(|| format!("no such file: {file}"))?;
    // Whoever serves web guests chose the file; a `% !TEX root` that a guest types must not lead
    // elsewhere, where the preview would stay after the line is gone.
    if http::guest_dir().is_some() {
        return Ok(given);
    }
    let bytes = std::fs::read(&given).map_err(|e| format!("cannot read {file}: {e}"))?;
    let Some(main) = find_main(&given, &String::from_utf8_lossy(&bytes)) else {
        return Ok(given);
    };
    if !main.is_file() {
        return Err(format!(
            "no such file: {}, the main file that {file} names",
            main.display()
        ));
    }
    if main != given {
        log(&format!("{file} is part of {}", main.display()));
    }
    Ok(main)
}

/// File name of the LuaTeX module built by `ltxpfork`.
const NATIVE: &str = if cfg!(target_os = "macos") {
    "libltxpfork.dylib"
} else {
    "libltxpfork.so"
};

/// `LTXP_NATIVE`, else `NATIVE` next to the binary or in `../lib/ltxp/`.
fn find_native() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("LTXP_NATIVE") {
        return Some(p.into());
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    [dir.join(NATIVE), dir.join("../lib/ltxp").join(NATIVE)]
        .into_iter()
        .find(|p| p.exists())
}

/// Write end of the self-pipe the signal handler pokes.
static SIGNAL_FD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

extern "C" fn on_signal(_: libc::c_int) {
    let fd = SIGNAL_FD.load(std::sync::atomic::Ordering::Relaxed);
    unsafe { libc::write(fd, [0u8].as_ptr().cast(), 1) };
}

/// Turns SIGTERM, SIGHUP and SIGINT into `Msg::Quit` so TeX processes are always killed.
fn handle_signals(tx: Sender<Msg>) {
    let mut fds = [0; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return;
    }
    for fd in fds {
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    SIGNAL_FD.store(fds[1], std::sync::atomic::Ordering::Relaxed);
    for s in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
        unsafe { libc::signal(s, on_signal as *const () as libc::sighandler_t) };
    }
    std::thread::spawn(move || {
        let mut b = 0u8;
        if unsafe { libc::read(fds[0], (&mut b as *mut u8).cast(), 1) } == 1 {
            let _ = tx.send(Msg::Quit);
        }
    });
}

struct Project {
    /// viewer address
    url: String,
    stop: Option<http::Stop>,
    /// TeX inputs outside `root` for the watcher to poll
    watch_extra: Sender<PathBuf>,
    /// `.bib` files outside `root` already sent to the watcher
    watched_bibs: HashSet<PathBuf>,
    /// last `errors` message, replayed to viewers that connect later
    errors: Value,
    main_tex: PathBuf,
    root: PathBuf,
    run_dir: PathBuf,
    engine: Engine,
    clients: Vec<TcpStream>,
    done: Option<Pdf>,
    partial: Option<Pdf>,
    /// run dirs of the partial PDFs a viewer still shows, as `ltxp_core::viewer` picks them:
    /// each has more pages than all newer ones
    viewed_partials: Vec<PathBuf>,
    auto_reruns: u32,
    diagnosed: HashSet<PathBuf>,
    /// content hash of each watched file as last seen on disk
    disk_hash: HashMap<PathBuf, u64>,
    /// bibtex/biber is running: its run counts as compiling, and no second one starts
    bib_running: Option<(Sender<()>, std::thread::JoinHandle<()>)>,
    /// bibtex/biber must run again after the next compile: it was asked for while already
    /// running, or what it wrote came too late for the compile it was meant for
    bib_owed: bool,
    /// generation that just finished, whose late writes still count as made during it
    ending: Option<u64>,
    /// non-inputs that changed during a run
    deferred: Deferred<PathBuf>,
    /// last seen disk text of TeX inputs, to find the first changed line
    disk_text: HashMap<PathBuf, String>,
    /// argument-free text macros of the project's inputs, refreshed on each done PDF
    macros: std::sync::Arc<sync::Macros>,
}

impl Project {
    /// The PDF the viewer shows on top: the partial if newer than the done one.
    fn shown(&self) -> Option<&Pdf> {
        match (&self.partial, &self.done) {
            (Some(p), Some(d)) if p.generation > d.generation => Some(p),
            (p, None) => p.as_ref(),
            (_, d) => d.as_ref(),
        }
    }

    /// TeX or bibtex/biber is at work, or TeX only just stopped.
    fn busy(&self) -> bool {
        self.engine.busy()
            || self.bib_running.is_some()
            || self.ending == Some(self.engine.generation())
    }

    fn broadcast(&mut self, v: &Value) {
        let line = format!("data: {v}\n\n");
        self.clients
            .retain_mut(|c| c.write_all(line.as_bytes()).is_ok());
    }
}

fn pdf_msg(p: &Pdf, first_changed: u64) -> Value {
    let kind = if p.kind == Kind::Done {
        "done"
    } else {
        "partial"
    };
    let dir = p.dir.file_name().unwrap_or_default().to_string_lossy();
    json!({ "type": "pdf", "gen": p.generation, "kind": kind, "firstChanged": first_changed, "url": format!("/out/{dir}/main.pdf") })
}

/// Pages of the partial PDF in run dir `dir`, which is named `g{generation}p{pages}`.
fn partial_pages(dir: &Path) -> Option<u64> {
    dir.file_name()?.to_str()?.split_once('p')?.1.parse().ok()
}

/// A cursor position shown before the PDF had the latest edit.
struct EarlyReveal {
    /// same for its repetition, so a viewer that found the spot does not scroll again
    id: u64,
    uri: String,
    pos: Value,
}

struct Server {
    tx: Sender<Msg>,
    /// editor attached over stdin/stdout
    lsp: bool,
    native: PathBuf,
    /// text of documents open in the editor, by canonical path
    docs: HashMap<PathBuf, String>,
    project: Option<Project>,
    next_id: u64,
    reveal_seq: u64,
    /// last editor cursor (uri, position), shown again when a viewer connects or a first PDF
    /// is ready, so the preview opens at the cursor
    cursor: Option<(String, Value)>,
    /// last reveal (uri, position), if no complete PDF had the latest edit then (a partial one
    /// may end before it): shown again once one has
    early_reveal: Option<EarlyReveal>,
    /// file whose paper to preview, though the editor may open files of other papers before it;
    /// from `initializationOptions.preview`, until that file is open
    first: Option<PathBuf>,
    /// ask the editor to open the viewer when a project starts; clients that open it
    /// themselves pass `initializationOptions.openBrowser = false`
    open_browser: bool,
    outside: Sender<Outside>,
    /// the folders that documents may read, once this thread is locked
    locked: Option<Vec<PathBuf>>,
    /// shared folders that the project uses, besides one that holds it
    shared: Vec<PathBuf>,
    inside: sandbox::Inside,
    /// why nothing compiles: a lock is needed and does not work
    refused: Option<String>,
}

impl Server {
    fn send(&mut self, v: Value) {
        if self.lsp {
            lsp::write(&mut std::io::stdout().lock(), v);
        }
    }

    /// `window/showMessage`; `kind` 1 is an error, 3 information. Also logged.
    fn show_message(&mut self, kind: u8, msg: &str) {
        log(msg);
        self.send(
            json!({ "method": "window/showMessage", "params": { "type": kind, "message": msg } }),
        );
    }

    fn request(&mut self, method: &str, params: Value) {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "id": id, "method": method, "params": params }));
    }

    fn handle(&mut self, msg: Msg) {
        self.lock_if_shared();
        match msg {
            Msg::Lsp(v) => self.on_lsp(v),
            Msg::Quit => self.quit(),
            Msg::Ev(id, line) => {
                if std::env::var_os("LTXP_DEBUG").is_some() {
                    let ms = SystemTime::now()
                        .duration_since(SystemTime::UNIX_EPOCH)
                        .map_or(0, |d| d.as_millis() % 100_000);
                    log(&format!(
                        "{ms} ev {}",
                        line.chars().take(60).collect::<String>()
                    ));
                }
                let Some(p) = &mut self.project else { return };
                if p.engine.id != id {
                    return; // from a preview that ended
                }
                let pdf = p.engine.on_event(&line);
                let inputs = p.engine.take_new_inputs();
                // A paper can take in a file from a shared folder beside it.
                let shared = |f: &PathBuf| sandbox::shared_root(&f.canonicalize().ok()?);
                let shared: Vec<_> = inputs.iter().filter_map(shared).collect();
                for f in inputs {
                    // inside `root` too: the watcher does not scan deep or huge trees fully
                    let outside = !f.starts_with(&p.root);
                    if (outside || watched(&f)) && !f.to_string_lossy().contains("/texmf") {
                        let _ = p.watch_extra.send(f.clone());
                    }
                    if let Ok(t) = std::fs::read_to_string(&f) {
                        p.disk_text.entry(f).or_insert(t);
                    }
                }
                if let Some(pdf) = pdf {
                    self.on_pdf(pdf);
                }
                self.found_shared(shared);
            }
            Msg::Sse(mut s) => {
                let Some(p) = &mut self.project else { return };
                let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
                let partial = p.shown().filter(|pdf| pdf.kind == Kind::Partial);
                let replay: String = [p.done.as_ref(), partial]
                    .into_iter()
                    .flatten()
                    .map(|pdf| format!("data: {}\n\n", pdf_msg(pdf, 1)))
                    .collect();
                let replay = if p.errors.is_null() {
                    replay
                } else {
                    format!("{replay}data: {}\n\n", p.errors)
                };
                if s.write_all(replay.as_bytes()).is_ok() {
                    p.clients.push(s);
                    // 🧑 "When the preview first opens, it is not synchronized to the cursor position, which it should."
                    if let Some((uri, pos)) = self.cursor.clone() {
                        self.reveal(&uri, &pos, None);
                    }
                }
            }
            Msg::Click(v) => self.on_click(&v),
            Msg::Locate(v, stream) => self.on_locate(&v, stream),
            Msg::Find(v, stream) => self.on_find(&v, stream),
            Msg::Fs(path) if path.ends_with(sandbox::SHARED_MARK) => {
                self.found_shared(path.parent().map(Path::to_path_buf).into_iter().collect());
            }
            Msg::Fs(path) => self.on_fs(path),
            Msg::Tick => {
                self.gc_runs();
                self.check_alive();
            }
            Msg::Gone(pid) => self.on_gone(pid),
            Msg::RunEnded(generation) => {
                if let Some(p) = &mut self.project
                    && p.ending == Some(generation)
                {
                    p.ending = None;
                    self.apply_deferred();
                }
            }
            Msg::Retry(file) => {
                if let Some(p) = &mut self.project {
                    p.deferred.retry_due(&file);
                    if p.busy() {
                        p.deferred.note(file);
                    } else {
                        self.apply_changed(vec![file]);
                    }
                }
            }
            Msg::Watchdog(g) => {
                if let Some(p) = &mut self.project {
                    p.engine.on_watchdog(g);
                }
            }
            Msg::BibDone(id, g, dir) => self.on_bib_done(id, g, &dir),
            Msg::Jump(file, line, col) => {
                if !self.lsp {
                    return println!("{}:{}:{}", file.display(), line + 1, col + 1);
                }
                let pos = json!({ "line": line, "character": col });
                self.request("window/showDocument", json!({ "uri": path2uri(&file), "takeFocus": true, "selection": { "start": pos, "end": pos } }));
            }
            Msg::Reveal(seq, v) => {
                if seq == self.reveal_seq
                    && let Some(p) = &mut self.project
                {
                    p.broadcast(&v);
                }
            }
        }
    }

    fn found_shared(&mut self, folders: Vec<PathBuf>) {
        if self.locked.is_none() && !folders.is_empty() {
            self.shared.extend(folders);
            self.lock_if_shared();
        }
    }

    /// Locks ltxp as soon as the project's folder is shared, before anything a co-author wrote
    /// can compile, and compiles anew in a run dir that nothing unlocked has touched.
    fn lock_if_shared(&mut self) {
        if self.locked.is_some() || self.refused.is_some() {
            return;
        }
        let Some(p) = &mut self.project else { return };
        if sandbox::needed(&p.root, &self.shared, false).is_empty() {
            return;
        }
        let main_tex = p.main_tex.clone();
        let port = p.url.trim_end_matches('/').rsplit(':').next();
        let port = port.and_then(|port| port.parse().ok());
        for client in &p.clients {
            let _ = client.shutdown(std::net::Shutdown::Both);
        }
        if let Some(stop) = p.stop.take() {
            stop.stop();
        }
        self.close_project();
        self.show_message(
            3,
            "ltxp: this folder is shared, so LaTeX now runs locked in",
        );
        self.start_project_on(main_tex, port);
    }

    /// Locks this thread if documents in `root` need it.
    fn lock(&mut self, root: &Path, run_dir: &Path) {
        if let Some(locked) = &self.locked {
            if !locked.iter().any(|folder| root.starts_with(folder)) {
                self.refused = Some(format!(
                    "ltxp is locked to {}; restart it for another folder",
                    locked
                        .iter()
                        .map(|folder| folder.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            return;
        }
        let readable = sandbox::needed(root, &self.shared, true);
        if readable.is_empty() {
            return;
        }
        let lualatex = which("lualatex").unwrap_or_default();
        let result = sandbox::plan(&readable, root, run_dir, &self.native, &lualatex)
            .map_err(|error| error.to_string())
            .and_then(|(access, inside)| sandbox::lock(&access).map(|()| inside));
        match result {
            Ok(inside) => {
                self.inside = inside;
                self.locked = Some(readable);
            }
            Err(error) => {
                self.refused = Some(format!(
                    "ltxp does not compile this shared folder: co-authors' LaTeX could run any command here, and locking it in failed: {error}. If you trust everyone who can edit, start your editor with LTXP_SANDBOX=off"
                ));
            }
        }
    }

    fn start_project(&mut self, main_tex: PathBuf) {
        self.start_project_on(main_tex, None);
    }

    /// Starts the preview, on `port` if given and else on `LTXP_PORT` or any free one.
    fn start_project_on(&mut self, main_tex: PathBuf, port: Option<u16>) {
        let again = port.is_some();
        let root = main_tex
            .parent()
            .map_or_else(|| PathBuf::from("/"), Path::to_path_buf);
        let shm = Path::new("/dev/shm");
        let base = if let Some(base) = std::env::var_os("LTXP_RUN_BASE") {
            base.into()
        } else if shm.is_dir() {
            shm.to_path_buf()
        } else {
            std::env::temp_dir()
        };
        let port = port
            .or_else(|| std::env::var("LTXP_PORT").ok()?.parse().ok())
            .unwrap_or(0);
        // The previous preview may need a moment to let go of the port.
        let bind = || TcpListener::bind(("127.0.0.1", port));
        let listener = (0..if again { 20 } else { 0 })
            .find_map(|_| {
                bind()
                    .inspect_err(|_| std::thread::sleep(Duration::from_millis(50)))
                    .ok()
            })
            .map_or_else(bind, Ok);
        let listener = match listener {
            Ok(l) => l,
            Err(e) => {
                return self.show_message(1, &format!("ltxp: cannot listen on port {port}: {e}"));
            }
        };
        let (started, wait) = channel();
        let _ = self.outside.send(Outside::Start(base, started));
        let run = match wait.recv().map_err(std::io::Error::other).flatten() {
            Ok(run) => run,
            Err(e) => {
                return self.show_message(1, &format!("ltxp: cannot create run directory: {e}"));
            }
        };
        let run_dir = run.dir.clone();
        // From here on this thread, and all threads and programs it starts, may be locked.
        self.lock(&root, &run_dir);
        let engine = match Engine::new(
            main_tex.clone(),
            run,
            self.native.clone(),
            self.inside.clone(),
            self.tx.clone(),
        ) {
            Ok(e) => e,
            Err(e) => return log(&format!("cannot set up {}: {e}", run_dir.display())),
        };
        let url = format!(
            "http://127.0.0.1:{}/",
            listener.local_addr().map_or(0, |a| a.port())
        );
        let stop = match http::serve(listener, run_dir.clone(), self.tx.clone()) {
            Ok(stop) => stop,
            Err(e) => return log(&format!("cannot serve the preview: {e}")),
        };
        let (watch_tx, watch_rx) = channel();
        watch::spawn(root.clone(), watched, watch_rx, self.tx.clone());
        let mut p = Project {
            url: url.clone(),
            stop: Some(stop),
            watch_extra: watch_tx,
            watched_bibs: HashSet::new(),
            errors: Value::Null,
            main_tex,
            root,
            run_dir,
            engine,
            clients: vec![],
            done: None,
            partial: None,
            viewed_partials: Vec::new(),
            auto_reruns: 0,
            diagnosed: HashSet::new(),
            disk_hash: HashMap::new(),
            bib_running: None,
            bib_owed: false,
            ending: None,
            deferred: Deferred::default(),
            disk_text: HashMap::new(),
            macros: Default::default(),
        };
        for (f, t) in &self.docs {
            p.engine.write_shadow(f, t);
        }
        if let Some(why) = &self.refused {
            p.engine.stop();
            p.errors = json!({ "type": "errors", "messages": [why], "noPdf": true });
        } else {
            p.engine.cold(None);
        }
        self.project = Some(p);
        if let Some(why) = self.refused.clone() {
            self.show_message(1, &why);
        }
        log(&format!("viewer at {url}"));
        if which("lualatex").is_none() {
            self.show_message(
                1,
                "ltxp: lualatex not found in PATH; install TeX Live (MacTeX on macOS) or fix PATH",
            );
        }
        if again {
            // The page that is open connects again by itself.
        } else if self.lsp {
            if self.open_browser {
                self.show_message(3, &format!("ltxp preview: {url}"));
                self.request(
                    "window/showDocument",
                    json!({ "uri": url, "external": true }),
                );
            }
        } else {
            let _ = self.outside.send(Outside::Open(url));
        }
    }

    /// bibtex/biber finished its work for generation `generation` in `dir`.
    fn on_bib_done(&mut self, id: u64, generation: u64, dir: &Path) {
        let Some(p) = &mut self.project else { return };
        if p.engine.id != id {
            return; // from a preview that ended
        }
        p.bib_running = None;
        if p.engine.generation() == generation {
            return p.engine.cold(Some(dir));
        }
        // the user typed meanwhile: run it again for what is current now, or after that
        p.bib_owed = true;
        if !p.engine.busy()
            && let Some(done) = p.done.clone()
        {
            p.bib_owed = false;
            self.rerun_if_stale(&done, true);
            self.apply_deferred();
        }
    }

    fn on_pdf(&mut self, pdf: Pdf) {
        let Some(p) = &mut self.project else { return };
        p.broadcast(&pdf_msg(&pdf, pdf.first_changed));
        if pdf.kind == Kind::Partial {
            p.viewed_partials
                .retain(|dir| partial_pages(dir) > partial_pages(&pdf.dir));
            p.viewed_partials.push(pdf.dir.clone());
            p.partial = Some(pdf);
            return;
        }
        let current = pdf.generation == p.engine.generation();
        let first_done = p.done.is_none();
        p.done = Some(pdf.clone());
        p.viewed_partials.clear();
        if first_done && let Some((uri, pos)) = self.cursor.clone() {
            self.reveal(&uri, &pos, None);
        } else if current && let Some(r) = self.early_reveal.take() {
            self.reveal(&r.uri, &r.pos, Some(r.id));
        }
        let Some(p) = &mut self.project else { return };
        let mut macros = sync::Macros::new();
        for (f, t) in &p.disk_text {
            sync::collect_macros(self.docs.get(f).unwrap_or(t), &mut macros);
        }
        p.macros = std::sync::Arc::new(macros);
        for bib in bib_files(&pdf.dir.join("main.aux"), &p.root) {
            if !bib.starts_with(&p.root) && p.watched_bibs.insert(bib.clone()) {
                let _ = p.watch_extra.send(bib);
            }
        }
        let mut errors = log_errors(&pdf.dir.join("main.log"));
        // Web guests see file names, not where the shared folder is on this computer.
        if let Some(shared) = http::guest_dir() {
            let prefix = format!("{}/", shared.display());
            errors = errors.iter().map(|e| e.replace(&prefix, "")).collect();
        }
        let no_pdf = !pdf.dir.join("main.pdf").is_file();
        p.errors = json!({ "type": "errors", "messages": errors, "noPdf": no_pdf, "stopped": no_pdf.then_some(pdf.generation) });
        p.broadcast(&p.errors.clone());
        if no_pdf {
            let first = errors.first().map_or("see the log", String::as_str);
            self.show_message(1, &format!("ltxp: LaTeX produced no PDF: {first}"));
        }
        self.publish_diagnostics(&pdf.dir);
        let owed = self
            .project
            .as_mut()
            .is_some_and(|p| std::mem::take(&mut p.bib_owed));
        self.rerun_if_stale(&pdf, owed);
        let Some(p) = &mut self.project else { return };
        p.ending = Some(pdf.generation);
        self.send_after(RUN_TAIL, Msg::RunEnded(pdf.generation));
    }

    fn send_after(&self, delay: Duration, msg: Msg) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            std::thread::sleep(delay);
            let _ = tx.send(msg);
        });
    }

    /// Compiles again for what changed during the run that just ended.
    fn apply_deferred(&mut self) {
        let Some(p) = &mut self.project else { return };
        if p.busy() {
            return;
        }
        let due = p.deferred.after_run();
        let mut now = vec![];
        for (file, delay_s) in due {
            if delay_s == 0 {
                now.push(file);
                continue;
            }
            let name = file.display();
            log(&format!(
                "{name} keeps changing during runs; next in {delay_s} s"
            ));
            self.send_after(Duration::from_secs(delay_s.into()), Msg::Retry(file));
        }
        self.apply_changed(now);
    }

    /// Compiles again for those of `files` whose content changed since TeX saw it.
    fn apply_changed(&mut self, files: Vec<PathBuf>) {
        let Some(p) = &mut self.project else { return };
        let changed: Vec<PathBuf> = files
            .into_iter()
            .filter(|f| match std::fs::read(f) {
                Ok(bytes) => {
                    let h = content_hash(&bytes);
                    p.disk_hash.insert(f.clone(), h) != Some(h)
                }
                // an input that was removed
                Err(_) => {
                    p.disk_hash.remove(f);
                    p.disk_text.remove(f).is_some()
                }
            })
            .collect();
        if changed.is_empty() {
            return;
        }
        for f in &changed {
            log(&format!("{} changed on disk during the run", f.display()));
        }
        p.auto_reruns = 0;
        let bib = changed
            .iter()
            .any(|f| f.extension().is_some_and(|e| e == "bib"));
        match p.done.clone() {
            // bibtex/biber, then a compile that reads the other changed files too
            Some(done) if bib => self.rerun_if_stale(&done, true),
            Some(done) => p.engine.cold(Some(&done.dir)),
            None => p.engine.cold(None),
        }
    }

    /// Sends the errors of the run in `dir` (`-file-line-error` log lines) for project files.
    fn publish_diagnostics(&mut self, dir: &Path) {
        let Some(p) = &mut self.project else { return };
        let log = std::fs::read(dir.join("main.log")).unwrap_or_default();
        let mut by_file: HashMap<PathBuf, Vec<Value>> =
            p.diagnosed.drain().map(|f| (f, vec![])).collect();
        for line in named_errors(&String::from_utf8_lossy(&log)) {
            let Some((file, l, msg)) = parse_error(&line) else {
                continue;
            };
            let file = p.root.join(file).components().collect::<PathBuf>();
            if !file.is_file() || file.to_string_lossy().contains("/texmf") {
                continue;
            }
            let range = json!({ "start": { "line": l.saturating_sub(1), "character": 0 }, "end": { "line": l.saturating_sub(1), "character": 1000 } });
            by_file
                .entry(file)
                .or_default()
                .push(json!({ "range": range, "severity": 1, "source": "ltxp", "message": msg }));
        }
        p.diagnosed = by_file
            .iter()
            .filter(|(_, d)| !d.is_empty())
            .map(|(f, _)| f.clone())
            .collect();
        for (f, d) in by_file {
            self.send(json!({ "method": "textDocument/publishDiagnostics", "params": { "uri": path2uri(&f), "diagnostics": d } }));
        }
    }

    /// Cross-references and citations settle over runs: when a finished run wrote aux files
    /// different from those it started with, runs bibtex/biber if needed and compiles again.
    /// Heavy: such a rerun is a whole `Engine::cold` compile.
    fn rerun_if_stale(&mut self, pdf: &Pdf, force: bool) {
        let Some(p) = &mut self.project else { return };
        let aux = std::fs::read_to_string(pdf.dir.join("main.aux")).unwrap_or_default();
        let bib = bib_tool(pdf.dir.join("main.bcf").exists(), &aux);
        let aux_changed = seed_sig(&pdf.dir) != pdf.seed;
        match rerun_decision(
            aux_changed,
            force,
            p.auto_reruns,
            MAX_AUTO_RERUNS,
            bib != Bib::None,
        ) {
            Rerun::No => return,
            Rerun::Cold => {
                p.auto_reruns += 1;
                return p.engine.cold(Some(&pdf.dir));
            }
            Rerun::BibThenCold if p.bib_running.is_some() => return p.bib_owed = true,
            Rerun::BibThenCold => p.auto_reruns += 1,
        }
        let (stop, stopped) = channel();
        let bib = if bib == Bib::Biber { "biber" } else { "bibtex" };
        let (id, tx, generation, dir, root) = (
            p.engine.id,
            self.tx.clone(),
            p.engine.generation(),
            pdf.dir.clone(),
            p.root.clone(),
        );
        let mut cmd = p.engine.tool(bib);
        let worker = std::thread::spawn(move || {
            // The run dir holds files the document writes itself (`filecontents`).
            let inputs = format!("{}:{}:", dir.display(), root.display());
            // bibtex runs in the project dir like a normal build, so `\bibliography{../refs}`
            // resolves there, and writes `main.bbl` next to the run's `main.aux`.
            if bib == "bibtex" {
                cmd.arg(dir.join("main"))
                    .current_dir(&root)
                    .env("openout_any", "a");
            } else {
                cmd.arg("main").current_dir(&dir);
            }
            cmd.env("BIBINPUTS", &inputs)
                .env("BSTINPUTS", &inputs)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if let Ok(child) = cmd.spawn() {
                wait_or_kill(child, BIB_LIMIT, stopped);
            }
            let _ = tx.send(Msg::BibDone(id, generation, dir));
        });
        p.bib_running = Some((stop, worker));
    }

    /// Removes run dirs the viewer no longer needs.
    fn gc_runs(&mut self) {
        let Some(p) = &self.project else { return };
        // large files that runs share (see `ltxpfork`) and no run dir links to any more; a new one
        // is not linked yet
        for e in std::fs::read_dir(p.run_dir.join("store"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let unused = e.metadata().is_ok_and(|m| {
                let age = m.modified().ok().and_then(|t| t.elapsed().ok());
                m.nlink() == 1 && age.is_some_and(|age| age > GC_INTERVAL)
            });
            if unused {
                let _ = std::fs::remove_file(e.path());
            }
        }
        let keep: Vec<&Path> = [&p.done, &p.partial]
            .into_iter()
            .flatten()
            .map(|pdf| pdf.dir.as_path())
            .chain(p.viewed_partials.iter().map(PathBuf::as_path))
            .collect();
        let live = format!("g{}", p.engine.generation());
        for e in std::fs::read_dir(&p.run_dir)
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = e.file_name().to_string_lossy().into_owned();
            let is_run = name.starts_with('g')
                && name[1..]
                    .split('p')
                    .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
            if !is_run
                || keep.contains(&e.path().as_path())
                || name == live
                || name.starts_with(&format!("{live}p"))
            {
                continue;
            }
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| t.elapsed().is_ok_and(|d| d > GC_INTERVAL));
            if old {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }

    /// A process that just finished looks gone while its `done` event is still on the way, so
    /// ask again after a moment.
    fn check_alive(&mut self) {
        let Some(p) = &mut self.project else { return };
        for pid in p.engine.gone() {
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                std::thread::sleep(TICK);
                let _ = tx.send(Msg::Gone(pid));
            });
        }
    }

    fn on_gone(&mut self, pid: i32) {
        let Some(p) = &mut self.project else { return };
        if !p.engine.on_dead(pid) {
            return;
        }
        p.ending = None;
        let msg = match p.engine.last_words(pid) {
            Some(said) => {
                format!("LaTeX stopped unexpectedly, saying: {said} (edit to compile again)")
            }
            None => {
                "LaTeX stopped unexpectedly (crashed or was killed); edit to compile again".into()
            }
        };
        p.errors = json!({ "type": "errors", "messages": [msg], "noPdf": p.done.is_none(), "stopped": p.engine.generation() });
        p.broadcast(&p.errors.clone());
        self.show_message(1, &format!("ltxp: {msg}"));
        self.apply_deferred();
    }

    /// Viewer click: jump the editor to the exact source character.
    fn on_click(&mut self, v: &Value) {
        let Some(click) = self.click(v) else { return };
        let (docs, tx) = (self.docs.clone(), self.tx.clone());
        std::thread::spawn(move || {
            if let Some((f, l, c)) = sync::inverse(&click, |f| read_text(&docs, f)) {
                let _ = tx.send(Msg::Jump(f, l, c));
            }
        });
    }

    fn on_locate(&self, v: &Value, stream: TcpStream) {
        let (Some(click), Some(shared)) = (self.click(v), http::guest_dir()) else {
            return http::reply_json(stream, &Value::Null);
        };
        let docs = self.docs.clone();
        std::thread::spawn(move || {
            let found = sync::inverse(&click, |f| read_text(&docs, f)).and_then(|(f, l, c)| {
                let file = f.strip_prefix(shared).ok()?.to_str()?.to_owned();
                Some(json!({ "file": file, "line": l, "character": c }))
            });
            http::reply_json(stream, &found.unwrap_or(Value::Null));
        });
    }

    fn on_find(&self, v: &Value, stream: TcpStream) {
        let query = (|| {
            let shared = http::guest_dir()?;
            let file = shared.join(v["file"].as_str()?).canonicalize().ok()?;
            let pdf = self.project.as_ref()?.shown()?.dir.join("main.pdf");
            let macros = self.project.as_ref()?.macros.clone();
            let text = read_text(&self.docs, file.strip_prefix(shared).ok().map(|_| &file)?)?;
            Some((pdf, file, text, macros))
        })();
        let Some((pdf, file, text, macros)) = query else {
            return http::reply_json(stream, &Value::Null);
        };
        let at = |k: &str| v[k].as_u64().unwrap_or(0) as usize;
        let (line, col) = (at("line"), at("character"));
        let inside = self.inside.clone();
        std::thread::spawn(move || {
            let found = sync::forward(&pdf, &file, line, col, &text, &macros, &inside);
            http::reply_json(stream, &found.unwrap_or(Value::Null));
        });
    }

    /// What `sync::inverse` needs to know about a click in the viewer.
    fn click(&self, v: &Value) -> Option<sync::Click> {
        let p = self.project.as_ref()?;
        let url = v["url"].as_str().unwrap_or("");
        let dir = p.run_dir.join(
            Path::new(url)
                .parent()
                .and_then(Path::file_name)
                .unwrap_or_default(),
        );
        // A partial PDF's dir is cleaned up once its generation finishes; that generation's
        // done PDF has the same pages, so map the click there.
        let dir = if dir.join("main.synctex").exists() {
            dir
        } else {
            let generation = |d: &Path| {
                let name = d.file_name()?.to_str()?.strip_prefix('g')?;
                name.split('p').next()?.parse::<u64>().ok()
            };
            match &p.done {
                Some(d) if generation(&dir).is_some() && generation(&dir) == Some(d.generation) => {
                    d.dir.clone()
                }
                _ => {
                    log(&format!(
                        "click on {url}: its PDF is gone and no done PDF of its generation exists"
                    ));
                    return None;
                }
            }
        };
        let chars = |k: &str| v[k].as_str().unwrap_or("").chars().collect();
        Some(sync::Click {
            pdf: dir.join("main.pdf"),
            page: v["page"].as_u64().unwrap_or(1),
            x: v["x"].as_f64().unwrap_or(0.0),
            y: v["y"].as_f64().unwrap_or(0.0),
            before: chars("before"),
            after: chars("after"),
            macros: p.macros.clone(),
            files: p
                .disk_text
                .keys()
                .cloned()
                .chain([p.main_tex.clone()])
                .collect(),
            inside: self.inside.clone(),
        })
    }

    /// Editor cursor: show the exact spot in the viewer. `again`: id of the earlier reveal
    /// that this repeats, now that the PDF has the latest edit. Takes one `synctex` run.
    fn reveal(&mut self, uri: &str, pos: &Value, again: Option<u64>) {
        let Some((pdf, generation, stale)) = self.project.as_ref().and_then(|p| {
            let done = p.done.as_ref().map(|d| d.generation);
            Some((
                p.shown()?.dir.join("main.pdf"),
                p.engine.generation(),
                done != Some(p.engine.generation()),
            ))
        }) else {
            return;
        };
        let file = uri2path(uri);
        let Some(text) = read_text(&self.docs, &file) else {
            return;
        };
        let (line, col) = (
            pos["line"].as_u64().unwrap_or(0) as usize,
            pos["character"].as_u64().unwrap_or(0) as usize,
        );
        self.reveal_seq += 1;
        let (seq, tx, inside) = (self.reveal_seq, self.tx.clone(), self.inside.clone());
        let id = again.unwrap_or(seq);
        self.early_reveal = stale.then(|| EarlyReveal {
            id,
            uri: uri.to_string(),
            pos: pos.clone(),
        });
        let macros = self
            .project
            .as_ref()
            .map(|p| p.macros.clone())
            .unwrap_or_default();
        std::thread::spawn(move || {
            match sync::forward(&pdf, &file, line, col, &text, &macros, &inside) {
                Some(mut v) => {
                    v["type"] = "reveal".into();
                    v["gen"] = generation.into();
                    v["stale"] = stale.into();
                    v["id"] = id.into();
                    let _ = tx.send(Msg::Reveal(seq, v));
                }
                None => log(&format!(
                    "no SyncTeX position for {}:{} in {}",
                    file.display(),
                    line + 1,
                    pdf.display()
                )),
            }
        });
    }

    /// An editor buffer changed from 0-based `first_line` on.
    fn on_edit(&mut self, file: &Path, first_line: usize) {
        let Some(p) = &mut self.project else {
            if self
                .first
                .as_ref()
                .is_some_and(|f| !self.docs.contains_key(f))
            {
                return;
            }
            let file = &self.first.take().unwrap_or_else(|| file.to_path_buf());
            let main = self.docs.get(file).and_then(|t| find_main(file, t));
            return main.into_iter().for_each(|m| self.start_project(m));
        };
        let Some(text) = self.docs.get(file) else {
            return;
        };
        if file.extension().is_some_and(|e| e == "bib") {
            return;
        }
        p.engine.write_shadow(file, text);
        p.auto_reruns = 0;
        p.engine.edit(file, first_line + 1);
    }

    /// A file in the project directory was written by something other than the editor.
    fn on_fs(&mut self, path: PathBuf) {
        let Some(p) = &mut self.project else { return };
        let Ok(bytes) = std::fs::read(&path) else {
            return self.on_removed(path);
        };
        let h = content_hash(&bytes);
        let old_hash = p.disk_hash.insert(path.clone(), h);
        let content_changed = old_hash != Some(h);
        let is_input =
            path == p.main_tex || p.engine.reads(&path) || p.disk_text.contains_key(&path);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let first_diff = p
            .disk_text
            .get(&path)
            .map_or(0, |old| first_diff_line(old, &text));
        let content_changed = content_changed && p.disk_text.get(&path) != Some(&text);
        let is_bib = path.extension().is_some_and(|e| e == "bib");
        let change = disk_change(
            self.docs.contains_key(&path),
            content_changed,
            is_input,
            p.busy(),
            is_bib,
            first_diff,
        );
        if change == DiskChange::Ignore {
            return;
        }
        if change == DiskChange::Later {
            // forget this content, so that it still counts as a change after the run
            match old_hash {
                Some(h) => p.disk_hash.insert(path.clone(), h),
                None => p.disk_hash.remove(&path),
            };
            return p.deferred.note(path);
        }
        log(&format!("{} changed on disk", path.display()));
        p.auto_reruns = 0;
        if is_input {
            p.disk_text.insert(path.clone(), text);
        }
        let done = p.done.clone();
        match (change, done) {
            (DiskChange::Edit(line), _) => p.engine.edit(&path, line + 1),
            (_, None) => p.engine.cold(None),
            (DiskChange::Bib, Some(d)) => self.rerun_if_stale(&d, true),
            (_, Some(d)) => p.engine.cold(Some(&d.dir)),
        }
    }

    /// A file that could not be read: recompiles if it is an input that no longer exists.
    fn on_removed(&mut self, path: PathBuf) {
        let Some(p) = &mut self.project else { return };
        if path.exists() || self.docs.contains_key(&path) || !p.disk_text.contains_key(&path) {
            return;
        }
        if p.busy() {
            // TeX's own tools may write and delete files during a run
            return p.deferred.note(path);
        }
        p.disk_text.remove(&path);
        p.disk_hash.remove(&path);
        log(&format!("{} was removed", path.display()));
        p.auto_reruns = 0;
        p.engine.edit(&path, 1);
    }

    fn on_lsp(&mut self, msg: Value) {
        let (id, method, params) = (
            &msg["id"],
            msg["method"].as_str().unwrap_or(""),
            &msg["params"],
        );
        let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
        match method {
            "initialize" => {
                self.open_browser = params["initializationOptions"]["openBrowser"].as_bool().unwrap_or(true);
                self.first = params["initializationOptions"]["preview"].as_str().map(uri2path);
                self.send(json!({ "id": id, "result": {
                "capabilities": {
                    "textDocumentSync": { "openClose": true, "change": 2, "save": true },
                    "executeCommandProvider": { "commands": ["ltxp.forwardSearch", "ltxp.previewUrl", "ltxp.logPath"] },
                },
                "serverInfo": { "name": "ltxp", "version": env!("CARGO_PKG_VERSION") },
            }}));
            }
            "textDocument/didOpen" => {
                let file = uri2path(uri);
                let text = params["textDocument"]["text"].as_str().unwrap_or("").to_string();
                let disk = std::fs::read_to_string(&file).unwrap_or_default();
                let line = first_diff_line(&disk, &text);
                let changed = disk != text;
                self.docs.insert(file.clone(), text);
                if self.project.is_none() || changed {
                    self.on_edit(&file, line);
                }
            }
            "textDocument/didChange" => {
                let file = uri2path(uri);
                let Some(text) = self.docs.get_mut(&file) else { return };
                let n_lines = text.lines().count();
                let line = apply_changes(text, params["contentChanges"].as_array().map_or(&[][..], Vec::as_slice));
                let n_new = text.lines().count();
                // someone else's edit above moves the spot without a message of the cursor
                if let Some(r) = &mut self.early_reveal
                    && uri2path(&r.uri) == file
                    && let Some(at) = r.pos["line"].as_u64()
                    && at > line as u64
                {
                    r.pos["line"] = (at + n_new as u64).saturating_sub(n_lines as u64).into();
                }
                self.on_edit(&file, line);
            }
            "textDocument/didSave" => {
                let file = uri2path(uri);
                if let Some(p) = &mut self.project
                    && let Some(done) = p.done.clone()
                    && file.extension().is_some_and(|e| e == "bib")
                {
                    p.auto_reruns = 0;
                    self.rerun_if_stale(&done, true);
                }
            }
            "textDocument/didClose" => {
                let file = uri2path(uri);
                let Some(text) = self.docs.remove(&file) else { return };
                let Some(p) = &mut self.project else { return };
                let disk = std::fs::read_to_string(&file).unwrap_or_default();
                p.engine.drop_shadow(&file);
                // TeX reads the disk from here on: later changes there count against this
                if let Some(seen) = p.disk_text.get_mut(&file) {
                    seen.clone_from(&disk);
                    p.disk_hash.insert(file.clone(), content_hash(disk.as_bytes()));
                }
                if disk != text {
                    p.engine.edit(&file, first_diff_line(&text, &disk) + 1);
                }
            }
            "ltxp/cursor" => {
                self.cursor = Some((uri.to_string(), params["position"].clone()));
                self.reveal(uri, &params["position"], None);
            }
            "workspace/executeCommand" => {
                let mut result = Value::Null;
                match params["command"].as_str() {
                    Some("ltxp.forwardSearch") => {
                        let args = &params["arguments"];
                        self.reveal(args[0].as_str().unwrap_or(""), &args[1], None);
                    }
                    Some("ltxp.logPath") => {
                        result = self.project.as_ref().and_then(|p| p.done.as_ref()).map_or(Value::Null, |d| {
                            // Copy, since the run dir it lives in is garbage-collected.
                            let log = copy_log(&d.dir);
                            log.map_or(Value::Null, |l| l.display().to_string().into())
                        })
                    }
                    // with a document URI: `{ "url", "main" }`, or `{ "otherMain", "main" }` if it
                    // is of another paper than `main`
                    Some("ltxp.previewUrl") => result = self.project.as_ref().map_or(Value::Null, |p| {
                        let file = params["arguments"][0].as_str().map(uri2path);
                        match file.and_then(|f| self.other_main(p, &f)) {
                            Some(main) => json!({ "otherMain": main, "main": p.main_tex }),
                            None if params["arguments"][0].is_string() => {
                                json!({ "url": p.url, "main": p.main_tex })
                            }
                            None => p.url.clone().into(),
                        }
                    }),
                    _ => {}
                }
                self.send(json!({ "id": id, "result": result }));
            }
            "shutdown" => {
                self.close_project();
                self.send(json!({ "id": id, "result": null }));
            }
            "exit" => self.quit(),
            "" => {}
            _ if !id.is_null() => self.send(json!({ "id": id, "error": { "code": -32601, "message": format!("unsupported: {method}") } })),
            _ => {}
        }
    }

    /// The main file of `file` if `p` does not preview it: it is not part of `p`'s project and
    /// has another main file.
    fn other_main(&self, p: &Project, file: &Path) -> Option<PathBuf> {
        if file == p.main_tex || p.engine.reads(file) || p.disk_text.contains_key(file) {
            return None;
        }
        let text = read_text(&self.docs, file)?;
        find_main(file, &text).filter(|main| *main != p.main_tex)
    }

    /// Kills all TeX processes and removes scratch files.
    fn close_project(&mut self) {
        if let Some(mut p) = self.project.take() {
            p.engine.close();
            if let Some((stop, worker)) = p.bib_running {
                drop(stop);
                let _ = worker.join();
            }
        }
    }

    fn quit(&mut self) {
        self.close_project();
        std::process::exit(0);
    }
}

fn content_hash(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

/// Files whose change on disk recompiles: watched extensions, not editor backups.
fn watched(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let ext_ok = path
        .extension()
        .is_some_and(|e| WATCHED_EXTS.iter().any(|w| e.eq_ignore_ascii_case(w)));
    ext_ok && !name.ends_with('~')
}

/// Path of executable `name` on PATH.
fn which(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

fn read_text(docs: &HashMap<PathBuf, String>, file: &Path) -> Option<String> {
    docs.get(file)
        .cloned()
        .or_else(|| std::fs::read_to_string(file).ok())
}

/// `% !TEX root = x` magic comment, else the file itself if it has `\documentclass` or
/// `\begin{document}` (the class may come from a file it reads), else a file that includes it.
/// The last case costs a `find_includer`.
fn find_main(file: &Path, text: &str) -> Option<PathBuf> {
    for line in text.lines() {
        let Some(c) = line.trim_start().strip_prefix('%') else {
            continue;
        };
        let c = c.trim_start();
        let is_root = c
            .as_bytes()
            .get(..9)
            .is_some_and(|b| b.eq_ignore_ascii_case(b"!tex root"));
        let Some(root) = c
            .get(9..)
            .filter(|_| is_root)
            .and_then(|r| r.trim_start().strip_prefix('='))
        else {
            continue;
        };
        let p = file.parent()?.join(root.trim());
        return Some(std::fs::canonicalize(&p).unwrap_or(p));
    }
    if has_documentclass(text)
        || has_command(text, "\\begin{document}")
        || inputs_documentclass(file, text)
    {
        return Some(file.to_path_buf());
    }
    find_includer(file)
}

/// Whether `text` (of `file`) `\\input`s or `\\include`s a file with `\\documentclass`: a
/// wrapper main file, e.g. one that sets macros and then inputs the real paper.
fn inputs_documentclass(file: &Path, text: &str) -> bool {
    let Some(dir) = file.parent() else {
        return false;
    };
    text.lines()
        .map(|l| l.split('%').next().unwrap_or(""))
        .flat_map(|l| {
            l.split("\\input{")
                .skip(1)
                .chain(l.split("\\include{").skip(1))
        })
        .filter_map(|rest| rest.split('}').next())
        .filter(|name| !name.contains('\\'))
        .any(|name| {
            let p = dir.join(name);
            let p = if p.extension().is_some() {
                p
            } else {
                p.with_extension("tex")
            };
            std::fs::read_to_string(p).is_ok_and(|t| has_documentclass(&t))
        })
}

fn has_documentclass(text: &str) -> bool {
    has_command(text, "\\documentclass")
}

/// Whether `text` has `command` outside comments.
fn has_command(text: &str, command: &str) -> bool {
    text.lines()
        .any(|l| l.split('%').next().unwrap_or("").contains(command))
}

/// The main file of a sub-file opened alone: a `.tex` file with `\documentclass` that refers to
/// `file` by its relative path (e.g. `\input{../sections/intro}`), else one that mentions its
/// name. Searches folders up to the git root (at most `MAIN_SEARCH_UP` levels), nearest first.
/// Heavy on disk: reads whole `.tex` files, up to about `MAIN_SEARCH_FILES`.
fn find_includer(file: &Path) -> Option<PathBuf> {
    let stem = file.file_stem()?.to_str()?;
    let mut by_name = None;
    let mut seen = HashSet::new();
    for (up, dir) in file.ancestors().skip(1).enumerate() {
        if up > MAIN_SEARCH_UP {
            break;
        }
        for cand in tex_files(dir, &mut seen) {
            let Ok(t) = std::fs::read_to_string(&cand) else {
                continue;
            };
            if cand == file || !has_documentclass(&t) || !t.contains(stem) {
                continue;
            }
            let rel = relative(cand.parent()?, &file.with_extension(""));
            if t.contains(&rel) {
                return Some(cand);
            }
            by_name.get_or_insert(cand);
        }
        if dir.join(".git").exists() {
            break;
        }
    }
    by_name
}

/// `.tex` files under `dir` (depth ≤ 3, non-hidden) not in `seen`, which collects them.
fn tex_files(dir: &Path, seen: &mut HashSet<PathBuf>) -> Vec<PathBuf> {
    let (mut out, mut stack) = (vec![], vec![(dir.to_path_buf(), 0)]);
    while let Some((d, depth)) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if e.file_name().as_encoded_bytes().starts_with(b".") || seen.len() > MAIN_SEARCH_FILES
            {
                continue;
            }
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                if depth < 3 {
                    stack.push((p, depth + 1));
                }
            } else if p.extension().is_some_and(|x| x == "tex") && seen.insert(p.clone()) {
                out.push(p);
            }
        }
    }
    out
}

/// `to` relative to directory `from`, with `/` separators, e.g. `../sections/intro`.
fn relative(from: &Path, to: &Path) -> String {
    let (f, t): (Vec<_>, Vec<_>) = (from.components().collect(), to.components().collect());
    let common = f.iter().zip(&t).take_while(|(a, b)| a == b).count();
    let ups = std::iter::repeat_n("..".to_string(), f.len() - common);
    let downs = t[common..]
        .iter()
        .map(|c| c.as_os_str().to_string_lossy().into_owned());
    ups.chain(downs).collect::<Vec<_>>().join("/")
}

/// `.bib` files named by `\bibdata{a,b}` in `aux`, relative to the project dir `root`.
fn bib_files(aux: &Path, root: &Path) -> Vec<PathBuf> {
    let aux = std::fs::read_to_string(aux).unwrap_or_default();
    aux.lines()
        .filter_map(|l| l.strip_prefix("\\bibdata{")?.strip_suffix('}'))
        .flat_map(|names| names.split(','))
        .map(|n| {
            root.join(if n.ends_with(".bib") {
                n.to_string()
            } else {
                format!("{n}.bib")
            })
        })
        .filter_map(|p| std::fs::canonicalize(p).ok())
        .collect()
}

/// Copies the log of the run in `dir` to `ltxp.log` in the run dir's parent, which garbage
/// collection keeps; returns that path.
fn copy_log(dir: &Path) -> Option<PathBuf> {
    let dst = dir.parent()?.join("ltxp.log");
    std::fs::copy(dir.join("main.log"), &dst).ok()?;
    Some(dst)
}

/// The first few error messages in a TeX log: `FILE:LINE: MESSAGE` or `! MESSAGE` lines.
fn log_errors(log: &Path) -> Vec<String> {
    let log = std::fs::read(log).unwrap_or_default();
    named_errors(&String::from_utf8_lossy(&log))
        .filter_map(|l| match parse_error(&l) {
            Some((file, line, msg)) => Some(format!("{file}:{line}: {msg}")),
            None => l.strip_prefix("! ").map(str::to_string),
        })
        .take(5)
        .collect()
}

/// The lines of a TeX log, with the unknown command added to `Undefined control sequence.`. TeX
/// shows it at the end of the next line, as in `l.3 some text \nosuchmacro`.
fn named_errors(log: &str) -> impl Iterator<Item = String> {
    let mut lines = log.lines().peekable();
    std::iter::from_fn(move || {
        let line = lines.next()?;
        let Some(head) = line.strip_suffix("Undefined control sequence.") else {
            return Some(line.to_string());
        };
        let name = lines.peek().and_then(|l| {
            let name = &l[l.rfind('\\')?..];
            (!name.trim_end().contains(' ')).then(|| name.trim_end())
        });
        Some(name.map_or_else(
            || line.to_string(),
            |n| format!("{head}Undefined control sequence: {n}"),
        ))
    })
}

/// `FILE:LINE: MESSAGE` from a `-file-line-error` log line.
fn parse_error(line: &str) -> Option<(&str, usize, &str)> {
    let mut start = 0;
    while let Some(i) = line[start..].find(':').map(|i| start + i) {
        let rest = &line[i + 1..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let file = &line[..i];
        if digits > 0
            && rest[digits..].starts_with(": ")
            && file.rsplit('/').next().is_some_and(|b| b.contains('.'))
        {
            return Some((file, rest[..digits].parse().ok()?, &rest[digits + 2..]));
        }
        start = i + 1;
    }
    None
}

/// Applies LSP incremental changes; returns the first changed 0-based line.
fn apply_changes(text: &mut String, changes: &[Value]) -> usize {
    let mut first = usize::MAX;
    for c in changes {
        let new = c["text"].as_str().unwrap_or("");
        if c["range"].is_null() {
            *text = new.to_string();
            first = 0;
            continue;
        }
        let starts = sync::line_starts(text);
        let off = |k: &str| {
            let p = &c["range"][k];
            sync::pos2byte(
                text,
                &starts,
                p["line"].as_u64().unwrap_or(0) as usize,
                p["character"].as_u64().unwrap_or(0) as usize,
            )
        };
        let (a, b) = (off("start"), off("end"));
        first = first.min(c["range"]["start"]["line"].as_u64().unwrap_or(0) as usize);
        text.replace_range(a..b.max(a), new);
    }
    first
}

fn uri2path(uri: &str) -> PathBuf {
    let raw = uri.strip_prefix("file://").unwrap_or(uri).as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let hex = raw
            .get(i + 1..i + 3)
            .and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        match (raw[i], hex) {
            (b'%', Some(b)) => {
                out.push(b);
                i += 3;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    let p = PathBuf::from(std::ffi::OsString::from(
        String::from_utf8_lossy(&out).into_owned(),
    ));
    std::fs::canonicalize(&p).unwrap_or_else(|_| {
        // not saved yet: name it by its folder, so that it keeps this name once saved
        let folder = p.parent().and_then(|d| std::fs::canonicalize(d).ok());
        folder
            .zip(p.file_name())
            .map(|(d, name)| d.join(name))
            .unwrap_or(p)
    })
}

fn path2uri(p: &Path) -> String {
    let mut s = String::from("file://");
    for &b in p.as_os_str().as_encoded_bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}
