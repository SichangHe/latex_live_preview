//! Lua 5.3 module for LuaTeX: fork-based snapshots of a running TeX process; see
//! `docs/engine.md`. The few Lua C API functions used are resolved against LuaTeX's own Lua
//! when the library is loaded.
use std::collections::HashMap;
use std::ffi::OsStr;
use std::ffi::{CStr, CString, c_char, c_int};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[allow(non_camel_case_types)]
type lua_State = std::ffi::c_void;
type LuaFn = unsafe extern "C" fn(*mut lua_State) -> c_int;

unsafe extern "C" {
    fn lua_pushinteger(l: *mut lua_State, n: i64);
    fn lua_pushstring(l: *mut lua_State, s: *const c_char) -> *const c_char;
    fn lua_pushnil(l: *mut lua_State);
    fn lua_createtable(l: *mut lua_State, narr: c_int, nrec: c_int);
    fn lua_pushcclosure(l: *mut lua_State, f: LuaFn, n: c_int);
    fn lua_setfield(l: *mut lua_State, idx: c_int, k: *const c_char);
    fn lua_toboolean(l: *mut lua_State, idx: c_int) -> c_int;
    fn luaL_checkinteger(l: *mut lua_State, arg: c_int) -> i64;
    fn luaL_checklstring(l: *mut lua_State, arg: c_int, len: *mut usize) -> *const c_char;
}

const MAX_FD: c_int = 256;

/// A writable output file open at the last recording fork.
struct Output {
    fd: c_int,
    /// path in the working directory, where TeX writes its outputs (`chapters/x.aux` for
    /// `\include`); base name of a file outside it
    name: CString,
    /// bytes written before the fork
    len: libc::off_t,
    /// read-only handle opened before the fork, so the prefix stays readable even after the
    /// parent renames (`main.synctex(busy)`) or deletes the file
    read_fd: c_int,
}

static mut RECORDED: Vec<Output> = Vec::new();

/// The other files in the working directory at the last recording fork (`main.bbl`, a `.toc` not
/// yet rewritten, a closed chapter `.aux`, ...): a resumed process reads them in its own output
/// dir. Held in memory, which forks share, as the parent goes on to rewrite them and its dir
/// gets deleted; a file that did not change since the last fork is not read again.
static mut OTHERS: Vec<Other> = Vec::new();

struct Other {
    /// relative path
    file: PathBuf,
    /// modification time (s, ns) and size when read
    stamp: (i64, i64, u64),
    bytes: Rc<[u8]>,
    /// of a large file, which is shared rather than copied: its hash
    hash: Option<u64>,
}

/// Files from this size on are written once to the store and hard-linked into output dirs.
const SHARE_BYTES: usize = 4 << 20;

fn stamp(meta: &std::fs::Metadata) -> (i64, i64, u64) {
    (meta.mtime(), meta.mtime_nsec(), meta.len())
}

unsafe fn push_str(l: *mut lua_State, s: &[u8]) {
    let c = CString::new(s).unwrap_or_default();
    unsafe { lua_pushstring(l, c.as_ptr()) };
}

unsafe fn arg_str<'a>(l: *mut lua_State, i: c_int) -> &'a CStr {
    unsafe { CStr::from_ptr(luaL_checklstring(l, i, std::ptr::null_mut())) }
}

#[cfg(target_os = "linux")]
fn fd_path(fd: c_int) -> Option<CString> {
    let p = std::fs::read_link(format!("/proc/self/fd/{fd}")).ok()?;
    CString::new(p.into_os_string().into_encoded_bytes()).ok()
}

#[cfg(target_os = "macos")]
fn fd_path(fd: c_int) -> Option<CString> {
    let mut buf = vec![0u8; libc::PATH_MAX as usize];
    if unsafe { libc::fcntl(fd, libc::F_GETPATH, buf.as_mut_ptr()) } < 0 {
        return None;
    }
    Some(CStr::from_bytes_until_nul(&buf).ok()?.to_owned())
}

/// Writable regular-file fds with names, offsets and read handles.
unsafe fn record_outputs() -> Vec<Output> {
    let mut out = Vec::new();
    let cwd = std::env::current_dir().unwrap_or_default();
    for fd in 3..MAX_FD {
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(fd, &mut st) } != 0 || st.st_mode & libc::S_IFMT != libc::S_IFREG {
            continue;
        }
        if unsafe { libc::fcntl(fd, libc::F_GETFL) } & libc::O_ACCMODE == libc::O_RDONLY {
            continue;
        }
        let Some(path) = fd_path(fd) else { continue };
        let full = Path::new(OsStr::from_bytes(path.as_bytes()));
        let within = full.strip_prefix(&cwd).ok();
        let base = within.or_else(|| full.file_name().map(Path::new));
        let Some(Ok(name)) = base.map(|b| CString::new(b.as_os_str().as_bytes())) else {
            continue;
        };
        let read_fd = unsafe { libc::open(path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
        if read_fd < 0 {
            continue;
        }
        let len = unsafe { libc::lseek(fd, 0, libc::SEEK_CUR) };
        out.push(Output {
            fd,
            name,
            len,
            read_fd,
        });
    }
    out
}

/// The files under the working directory that are not among `outputs`, taking unchanged ones
/// from `previous`.
fn record_others(outputs: &[Output], previous: Vec<Other>) -> Vec<Other> {
    let mut known: HashMap<_, _> = previous.into_iter().map(|o| (o.file.clone(), o)).collect();
    let mut others = Vec::new();
    let mut folders = vec![PathBuf::new()];
    while let Some(folder) = folders.pop() {
        for e in std::fs::read_dir(Path::new(".").join(&folder))
            .into_iter()
            .flatten()
            .flatten()
        {
            let file = folder.join(e.file_name());
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                folders.push(file);
                continue;
            }
            let name = file.as_os_str().as_bytes();
            if outputs.iter().any(|o| o.name.to_bytes() == name) {
                continue;
            }
            let Ok(meta) = std::fs::metadata(&file) else {
                continue;
            };
            if let Some(same) = known.remove(&file).filter(|o| o.stamp == stamp(&meta)) {
                others.push(same);
            } else if let Ok(bytes) = std::fs::read(&file) {
                // bibtex rewrites `.bbl` in place
                let share = bytes.len() >= SHARE_BYTES && file.extension() != Some("bbl".as_ref());
                let hash = share.then(|| {
                    let mut h = DefaultHasher::new();
                    bytes.hash(&mut h);
                    h.finish()
                });
                others.push(Other {
                    file,
                    stamp: stamp(&meta),
                    bytes: bytes.into(),
                    hash,
                });
            }
        }
    }
    others
}

/// Puts `other` into the working directory, `g*` in the run dir. A large file is a read-only hard
/// link to its copy in `store` beside it; the driver unlinks it before TeX writes it anew.
fn place(other: &mut Other) -> std::io::Result<()> {
    let _ = other.file.parent().map(std::fs::create_dir_all);
    let Some(hash) = other.hash else {
        return std::fs::write(&other.file, &other.bytes);
    };
    let store = std::env::current_dir()?.with_file_name("store");
    let kept = store.join(format!("{hash:016x}"));
    if std::fs::hard_link(&kept, &other.file).is_err() {
        std::fs::create_dir_all(&store)?;
        let new = store.join(format!("{hash:016x}.{}", std::process::id()));
        std::fs::write(&new, &other.bytes)?;
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o444))?;
        std::fs::rename(&new, &kept)?;
        std::fs::hard_link(&kept, &other.file)?;
    }
    // so that the next fork knows it without reading it
    other.stamp = stamp(&std::fs::metadata(&other.file)?);
    Ok(())
}

/// Drops the record, closing its read handles.
unsafe fn clear_record() {
    for o in unsafe { std::mem::take(&mut *std::ptr::addr_of_mut!(RECORDED)) } {
        unsafe { libc::close(o.read_fd) };
    }
}

/// `fork(record)`: flushes stdio and forks. With `record`, the child gets a fresh record of the
/// writable outputs for a later `detach`; a clone of a parked snapshot passes false to keep
/// the snapshot's record. Returns the child pid in the parent, 0 in the child, nil on failure.
unsafe extern "C" fn l_fork(l: *mut lua_State) -> c_int {
    unsafe {
        libc::fflush(std::ptr::null_mut());
        let record = lua_toboolean(l, 1) != 0;
        if record {
            clear_record();
            RECORDED = record_outputs();
            let previous = std::mem::take(&mut *std::ptr::addr_of_mut!(OTHERS));
            OTHERS = record_others(&*std::ptr::addr_of!(RECORDED), previous);
        }
        let pid = libc::fork();
        if pid != 0 && record {
            clear_record();
        }
        match pid {
            pid if pid < 0 => lua_pushnil(l),
            pid => lua_pushinteger(l, pid.into()),
        }
    }
    1
}

/// Copies the first `len` bytes of `src` to the start of `dst`.
unsafe fn copy_prefix(src: c_int, dst: c_int, len: libc::off_t) -> bool {
    let mut buf = vec![0u8; 1 << 20];
    let mut off: libc::off_t = 0;
    while off < len {
        let want = buf.len().min((len - off) as usize);
        let n = unsafe { libc::pread(src, buf.as_mut_ptr().cast(), want, off) };
        if n <= 0 || unsafe { libc::pwrite(dst, buf.as_ptr().cast(), n as usize, off) } != n {
            return false;
        }
        off += n as libc::off_t;
    }
    true
}

/// `detach(dir)`: makes `dir` the working directory, where TeX writes its outputs, and gives
/// every recorded output its own copy there holding the bytes written before the fork, so
/// processes never share output; the other files of the old directory are written there as they
/// were. Returns nil, or the path that failed.
unsafe extern "C" fn l_detach(l: *mut lua_State) -> c_int {
    unsafe {
        let dir = arg_str(l, 1);
        if libc::chdir(dir.as_ptr()) != 0 {
            push_str(l, dir.to_bytes());
            return 1;
        }
        for o in (*std::ptr::addr_of!(RECORDED)).iter() {
            let parent = Path::new(OsStr::from_bytes(o.name.to_bytes())).parent();
            let _ = parent.map(std::fs::create_dir_all);
            let dst = libc::open(
                o.name.as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_TRUNC | libc::O_CLOEXEC,
                0o644,
            );
            if dst < 0 || !copy_prefix(o.read_fd, dst, o.len) {
                push_str(l, o.name.to_bytes());
                return 1;
            }
            libc::dup2(dst, o.fd);
            libc::close(dst);
            libc::lseek(o.fd, o.len, libc::SEEK_SET);
        }
        for other in (*std::ptr::addr_of_mut!(OTHERS)).iter_mut() {
            if place(other).is_err() {
                push_str(l, other.file.as_os_str().as_bytes());
                return 1;
            }
        }
        clear_record();
        lua_pushnil(l);
    }
    1
}

/// The server alone reads the event FIFO. If even its cleanup helpers die,
/// parked snapshots still see the reader disappear and exit; not on macOS, whose `poll` does not
/// report it.
fn wait_for_command(fd: c_int, child: &mut c_int) -> std::io::Result<bool> {
    let Some(dir) = std::env::var_os("LTXP_RUN").map(PathBuf::from) else {
        return Ok(true);
    };
    let events = dir.join("ev");
    let pipe = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&events)?;
    let mut fds = [
        libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            fd: pipe.as_raw_fd(),
            events: 0,
            revents: 0,
        },
    ];
    loop {
        let timeout = if running(*child) {
            50
        } else {
            *child = 0;
            -1
        };
        match unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout) } {
            0 => continue,
            -1 => return Err(std::io::Error::last_os_error()),
            _ => break,
        }
    }
    Ok(fds[1].revents & (libc::POLLERR | libc::POLLHUP) == 0)
}

/// A parked snapshot is single-threaded and never auto-reaps. Only a
/// positive, still waitable child can be signalled before the next wait.
fn running(child: c_int) -> bool {
    child > 0 && unsafe { libc::waitpid(child, std::ptr::null_mut(), libc::WNOHANG) == 0 }
}

#[expect(clippy::disallowed_methods, reason = "`running` has just seen this child not yet waited for")]
fn cancel(child: c_int) {
    if running(child) {
        unsafe {
            libc::kill(child, libc::SIGKILL);
            libc::waitpid(child, std::ptr::null_mut(), 0);
        }
    }
}

/// `readline(fd, child)`: each new command or server exit ends the previous clone.
unsafe extern "C" fn l_readline(l: *mut lua_State) -> c_int {
    unsafe {
        let fd = luaL_checkinteger(l, 1) as c_int;
        let mut child = luaL_checkinteger(l, 2) as c_int;
        let command = wait_for_command(fd, &mut child);
        cancel(child);
        if !matches!(command, Ok(true)) {
            libc::_exit(0);
        }
        let mut buf = Vec::new();
        let mut c = 0u8;
        while libc::read(fd, (&mut c as *mut u8).cast(), 1) == 1 && c != b'\n' {
            buf.push(c);
        }
        push_str(l, &buf);
    }
    1
}

/// `mkfifo(path)`: creates a FIFO and opens it read-write so the open never blocks; returns fd.
unsafe extern "C" fn l_mkfifo(l: *mut lua_State) -> c_int {
    unsafe {
        let p = arg_str(l, 1);
        // A parked snapshot must be the only reaper of the clones it forks.
        if libc::signal(libc::SIGCHLD, libc::SIG_DFL) == libc::SIG_ERR {
            libc::_exit(1);
        }
        libc::mkfifo(p.as_ptr(), 0o600);
        lua_pushinteger(l, libc::open(p.as_ptr(), libc::O_RDWR).into());
    }
    1
}

/// `exit(code)`: exits without atexit handlers or stdio flushes, so a dropped snapshot never
/// touches shared output.
unsafe extern "C" fn l_exit(l: *mut lua_State) -> c_int {
    unsafe { libc::_exit(luaL_checkinteger(l, 1) as c_int) }
}

/// `realpath(path)`: `path` without `..` and symlinks, or nil if there is no such file.
unsafe extern "C" fn l_realpath(l: *mut lua_State) -> c_int {
    unsafe {
        let path = OsStr::from_bytes(arg_str(l, 1).to_bytes());
        match std::fs::canonicalize(path) {
            Ok(p) => push_str(l, p.as_os_str().as_bytes()),
            Err(_) => lua_pushnil(l),
        }
    }
    1
}

#[test]
fn cancel_only_waitable_children() -> std::io::Result<()> {
    let mut done = std::process::Command::new("true").spawn()?;
    done.wait()?;
    assert!(!running(done.id() as c_int));
    cancel(done.id() as c_int);
    let live = std::process::Command::new("sleep").arg("30").spawn()?;
    let pid = live.id() as c_int;
    assert!(running(pid));
    cancel(pid);
    assert!(!running(pid));
    Ok(())
}

/// `reap()`: collects exited children without blocking.
unsafe extern "C" fn l_reap(_l: *mut lua_State) -> c_int {
    while unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) } > 0 {}
    0
}

unsafe extern "C" fn l_getpid(l: *mut lua_State) -> c_int {
    unsafe { lua_pushinteger(l, libc::getpid().into()) };
    1
}

/// # Safety
/// Called by Lua's `package.loadlib` with a valid state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn luaopen_ltxpfork(l: *mut lua_State) -> c_int {
    let fns: [(&CStr, LuaFn); 8] = [
        (c"fork", l_fork),
        (c"detach", l_detach),
        (c"readline", l_readline),
        (c"mkfifo", l_mkfifo),
        (c"exit", l_exit),
        (c"reap", l_reap),
        (c"getpid", l_getpid),
        (c"realpath", l_realpath),
    ];
    unsafe {
        lua_createtable(l, 0, fns.len() as c_int);
        for (name, f) in fns {
            lua_pushcclosure(l, f, 0);
            lua_setfield(l, -2, name.as_ptr());
        }
    }
    1
}
