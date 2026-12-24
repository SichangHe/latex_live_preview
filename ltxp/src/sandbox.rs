//! Locks this thread, and every thread and program started from it, so that a document can reach
//! only the shared folder, TeX and the run dir. See `docs/sandbox.md`.
//!
//! ltxp locks itself, not only LaTeX: a document can put links into the run dir, which an unlocked
//! ltxp would follow when it copies, serves or overwrites files there.

use std::ffi::OsString;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The folder TeamTypeV keeps in a shared folder. It never syncs, so no co-author can remove it.
pub const SHARED_MARK: &str = ".teamtypev";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// lock once the folder is shared
    Auto,
    On,
    Off,
}

/// From `LTXP_SANDBOX`. Settings are environment variables because co-authors can edit any file in
/// the project.
pub fn mode(value: Option<&str>) -> Mode {
    match value {
        Some("off") => Mode::Off,
        None | Some("" | "auto") => Mode::Auto,
        // A misspelled value must not unlock.
        Some(_) => Mode::On,
    }
}

/// The shared folder that holds `dir`.
pub fn shared_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|dir| dir.join(SHARED_MARK).is_dir())
        .map(Path::to_path_buf)
}

const MAX_DIRS: usize = 512;
const MAX_DEPTH: usize = 4;

/// Shared folders that `dir` holds or links to, e.g. only `sections/` of a paper is shared.
fn shared_below(dir: &Path) -> Vec<PathBuf> {
    let mut found = vec![];
    let (mut todo, mut n_dirs) = (
        std::collections::VecDeque::from([(dir.to_path_buf(), 0)]),
        0,
    );
    while let Some((dir, depth)) = todo.pop_front() {
        n_dirs += 1;
        if n_dirs > MAX_DIRS {
            break;
        }
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_symlink() {
                let target = path.canonicalize().ok();
                found.extend(target.and_then(|target| shared_root(&target)));
            } else if kind.is_dir() && entry.file_name() == SHARED_MARK {
                found.push(dir.clone());
            } else if kind.is_dir()
                && depth < MAX_DEPTH
                && !entry.file_name().as_encoded_bytes().starts_with(b".")
            {
                todo.push_back((path, depth + 1));
            }
        }
    }
    found
}

/// What must be locked for documents in `dir` now: the folders that LaTeX may read, none if no
/// lock is needed. `shared` are shared folders already known to be in use.
/// `thorough` also looks below `dir`, which is too slow for every message.
pub fn needed(dir: &Path, shared: &[PathBuf], thorough: bool) -> Vec<PathBuf> {
    let mode = mode(std::env::var("LTXP_SANDBOX").ok().as_deref());
    if mode == Mode::Off {
        return vec![];
    }
    let mut readable = shared.to_vec();
    readable.extend(shared_root(dir));
    if thorough {
        readable.extend(shared_below(dir));
    }
    if mode == Mode::On || !readable.is_empty() {
        readable.push(dir.to_path_buf());
    }
    readable
}

fn setting(name: &str) -> Vec<PathBuf> {
    std::env::var_os(name)
        .map(|paths| std::env::split_paths(&paths).collect())
        .unwrap_or_default()
}

fn kpsewhich(variable: &str) -> Vec<PathBuf> {
    let output = Command::new("kpsewhich")
        .arg(format!("-var-value={variable}"))
        .stdin(Stdio::null())
        .output();
    let value = output.map(|out| out.stdout).unwrap_or_default();
    std::env::split_paths(String::from_utf8_lossy(&value).trim())
        .filter(|path| path.is_absolute())
        .collect()
}

/// The TeX installation that holds `lualatex`, if it is not the system's.
fn tex_root(lualatex: &Path) -> Option<PathBuf> {
    let program = lualatex.canonicalize().ok()?;
    let root = program
        .ancestors()
        .find(|dir| dir.join("texmf-dist").is_dir())?;
    let home = std::env::home_dir().and_then(|home| home.canonicalize().ok());
    // Never the home folder or something above it.
    (!home.is_some_and(|home| home.starts_with(root))).then(|| root.to_path_buf())
}

/// What the lock leaves open.
#[cfg_attr(
    not(target_os = "linux"),
    expect(dead_code, reason = "only Linux has the lock")
)]
pub struct Access {
    read: Vec<PathBuf>,
    write: Vec<PathBuf>,
}

/// The environment of programs started inside the lock.
#[derive(Clone, Default)]
pub struct Inside {
    env: Vec<(&'static str, OsString)>,
    #[cfg(target_os = "linux")]
    filter: std::sync::Arc<seccompiler::BpfProgram>,
}

impl Inside {
    /// Applies to a TeX program that ltxp starts.
    pub fn prepare(&self, command: &mut Command) {
        command.envs(self.env.iter().map(|(key, value)| (key, value)));
        #[cfg(target_os = "linux")]
        if !self.filter.is_empty() {
            use std::os::unix::process::CommandExt;
            let filter = self.filter.clone();
            // SAFETY: only system calls, on a filter made before the fork.
            unsafe {
                command.pre_exec(move || {
                    seccompiler::apply_filter(&filter)
                        .map_err(|_| std::io::Error::from_raw_os_error(libc::EPERM))
                });
            }
        }
    }
}

/// Collects what to leave open. Runs before the lock, since it starts programs and makes folders.
pub fn plan(
    readable: &[PathBuf],
    root: &Path,
    run_dir: &Path,
    native: &Path,
    lualatex: &Path,
) -> std::io::Result<(Access, Inside)> {
    // TeX's font cache holds Lua code that every later LaTeX runs, so locked runs get their own,
    // one for each shared folder: else one paper's co-authors could read another paper through it.
    let mut hasher = DefaultHasher::new();
    shared_root(root)
        .as_deref()
        .unwrap_or(root)
        .hash(&mut hasher);
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".cache")))
        .ok_or_else(|| std::io::Error::other("no home folder"))?
        .join("ltxp/locked-texmf-var")
        .join(format!("{:016x}", hasher.finish()));
    std::fs::create_dir_all(&cache)?;
    let tmp = run_dir.join("tmp");
    std::fs::create_dir_all(&tmp)?;

    let mut read = readable.to_vec();
    read.push(native.to_path_buf());
    read.extend(tex_root(lualatex));
    for variable in ["TEXMFHOME", "TEXMFCONFIG", "TEXMFLOCAL"] {
        read.extend(kpsewhich(variable));
    }
    if let Some(home) = std::env::home_dir() {
        read.extend([".fonts", ".local/share/fonts"].map(|dir| home.join(dir)));
    }
    read.extend(
        [
            "/usr",
            "/bin",
            "/lib",
            "/lib64",
            "/etc/ld.so.cache",
            "/etc/fonts",
            "/etc/texmf",
            "/etc/alternatives",
            "/var/lib/texmf",
            "/dev/urandom",
        ]
        .map(PathBuf::from),
    );
    read.extend(setting("LTXP_SANDBOX_READ"));
    let mut write = vec![run_dir.to_path_buf(), cache.clone(), "/dev/null".into()];
    write.extend(setting("LTXP_SANDBOX_WRITE"));
    let inside = Inside {
        env: vec![
            ("TEXMFVAR", cache.into_os_string()),
            ("TMPDIR", tmp.into_os_string()),
        ],
        #[cfg(target_os = "linux")]
        filter: std::sync::Arc::new(linux::no_signals().map_err(std::io::Error::other)?),
    };
    Ok((Access { read, write }, inside))
}

#[cfg(not(target_os = "linux"))]
pub fn lock(_: &Access) -> Result<(), String> {
    Err("this system has no lock that ltxp can use".into())
}

/// Locks this thread for good. Threads and programs started before stay as they were.
#[cfg(target_os = "linux")]
pub fn lock(access: &Access) -> Result<(), String> {
    linux::lock(access).map_err(|error| {
        crate::log(&format!("cannot lock: {error}"));
        "it needs Linux 6.7 or later with Landlock on (see the log)".into()
    })
}

#[cfg(target_os = "linux")]
mod linux {
    use super::Access;
    use landlock::{
        ABI, Access as _, AccessFs, AccessNet, CompatLevel, Compatible, PathBeneath, PathFd,
        Ruleset, RulesetAttr, RulesetCreatedAttr,
    };
    use seccompiler::{
        BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
        SeccompRule, sock_filter,
    };
    use std::collections::BTreeMap;
    use std::error::Error;

    /// Linux 6.7, the first with network rules. Older kernels get an error, not a weaker lock.
    const LANDLOCK: ABI = ABI::V4;

    pub fn lock(access: &Access) -> Result<(), Box<dyn Error>> {
        let mut rules = Ruleset::default()
            .set_compatibility(CompatLevel::HardRequirement)
            .handle_access(AccessFs::from_all(LANDLOCK))?
            // No rule allows a port. The viewer's port is bound before.
            .handle_access(AccessNet::from_all(LANDLOCK))?
            .create()?;
        for (paths, allowed) in [
            (&access.read, AccessFs::from_read(LANDLOCK)),
            (&access.write, AccessFs::from_all(LANDLOCK)),
        ] {
            for path in paths.iter().filter(|path| path.exists()) {
                let allowed = if path.is_dir() {
                    allowed
                } else {
                    allowed & AccessFs::from_file(LANDLOCK)
                };
                rules = rules.add_rule(PathBeneath::new(PathFd::new(path)?, allowed))?;
            }
        }
        // Built before the lock: a failure must leave nothing half locked.
        let filters = [no_x32(), no_other_ways_out()?];
        rules.restrict_self()?;
        for filter in filters.iter().filter(|filter| !filter.is_empty()) {
            seccompiler::apply_filter(filter)?;
        }
        Ok(())
    }

    /// Landlock covers TCP only. This also closes UDP and local sockets such as D-Bus, through
    /// which a program could be started outside, and ways into other processes.
    fn no_other_ways_out() -> Result<BpfProgram, Box<dyn Error>> {
        let argument =
            |index, op, value| SeccompCondition::new(index, SeccompCmpArgLen::Dword, op, value);
        // The viewer's port exists already, so nothing inside needs a new socket.
        // `kill(-1)` reaches every process of the user.
        let everyone = SeccompRule::new(vec![argument(0, SeccompCmpOp::Eq, 0xffff_ffff)?])?;
        let mut calls: BTreeMap<i64, Vec<SeccompRule>> = [
            libc::SYS_socket,
            libc::SYS_io_uring_setup,
            libc::SYS_ptrace,
            libc::SYS_process_vm_readv,
            libc::SYS_process_vm_writev,
            libc::SYS_unshare,
            libc::SYS_setns,
            libc::SYS_mount,
            libc::SYS_bpf,
            libc::SYS_perf_event_open,
            libc::SYS_userfaultfd,
            libc::SYS_keyctl,
            libc::SYS_add_key,
            libc::SYS_request_key,
            // Memory and queues of the user's other programs, which are not files.
            libc::SYS_shmget,
            libc::SYS_shmat,
            libc::SYS_shmctl,
            libc::SYS_semget,
            libc::SYS_semop,
            libc::SYS_semtimedop,
            libc::SYS_semctl,
            libc::SYS_msgget,
            libc::SYS_msgsnd,
            libc::SYS_msgrcv,
            libc::SYS_msgctl,
            libc::SYS_mq_open,
            libc::SYS_mq_unlink,
        ]
        .map(|call| (call, vec![]))
        .into();
        calls.insert(libc::SYS_kill, vec![everyone]);
        let second = |values: &[u32]| {
            let rule = |value: &u32| {
                SeccompRule::new(vec![argument(1, SeccompCmpOp::Eq, u64::from(*value))?])
            };
            values.iter().map(rule).collect::<Result<Vec<_>, _>>()
        };
        // A pipe can have the kernel send any signal to any process of the user:
        // F_SETOWN, F_SETSIG, F_SETOWN_EX; and by `ioctl` FIOSETOWN, SIOCSPGRP.
        calls.insert(libc::SYS_fcntl, second(&[8, 10, 15])?);
        // TIOCSTI and TIOCLINUX type into the terminal that ltxp was started from.
        calls.insert(libc::SYS_ioctl, second(&[0x8901, 0x8902, 0x5412, 0x541c])?);
        forbid(calls)
    }

    /// Kernels before 6.12 let a locked program signal any process of the same user. ltxp itself
    /// must stop its runs, so this is for the TeX programs only.
    pub fn no_signals() -> Result<BpfProgram, String> {
        forbid(
            [
                libc::SYS_kill,
                libc::SYS_tkill,
                libc::SYS_tgkill,
                libc::SYS_rt_sigqueueinfo,
                libc::SYS_rt_tgsigqueueinfo,
                libc::SYS_pidfd_send_signal,
                libc::SYS_pidfd_getfd,
                libc::SYS_setpriority,
                libc::SYS_sched_setaffinity,
                libc::SYS_prlimit64,
            ]
            .map(|call| (call, vec![]))
            .into(),
        )
        .map_err(|error| error.to_string())
    }

    /// Some kernels offer every system call under a second number, which the other rules, made for
    /// the usual numbers, would let through.
    fn no_x32() -> BpfProgram {
        if !cfg!(target_arch = "x86_64") {
            return vec![];
        }
        let step = |code: u32, jt, jf, k| sock_filter {
            code: code as u16,
            jt,
            jf,
            k,
        };
        let number_has_bit = libc::BPF_JMP | libc::BPF_JSET | libc::BPF_K;
        vec![
            step(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, 0, 0, 0),
            step(number_has_bit, 0, 1, 0x4000_0000),
            step(
                libc::BPF_RET,
                0,
                0,
                libc::SECCOMP_RET_ERRNO | libc::EPERM as u32,
            ),
            step(libc::BPF_RET, 0, 0, libc::SECCOMP_RET_ALLOW),
        ]
    }

    fn forbid(calls: BTreeMap<i64, Vec<SeccompRule>>) -> Result<BpfProgram, Box<dyn Error>> {
        Ok(SeccompFilter::new(
            calls,
            SeccompAction::Allow,
            SeccompAction::Errno(libc::EPERM as u32),
            std::env::consts::ARCH.try_into()?,
        )?
        .try_into()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn misspelled_setting_locks() {
        assert_eq!(mode(None), Mode::Auto);
        assert_eq!(mode(Some("off")), Mode::Off);
        assert_eq!(mode(Some("of")), Mode::On);
    }

    #[test]
    fn finds_the_shared_folder_above_a_paper() {
        let root = std::env::temp_dir().join(format!("ltxp-shared-{}", std::process::id()));
        let paper = root.join("papers/one");
        std::fs::create_dir_all(&paper).unwrap();
        assert_eq!(shared_root(&paper), None);
        std::fs::create_dir(root.join(SHARED_MARK)).unwrap();
        assert_eq!(shared_root(&paper), Some(root.clone()));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn finds_shared_folders_below_and_behind_links() {
        let root = std::env::temp_dir().join(format!("ltxp-below-{}", std::process::id()));
        let root = {
            std::fs::create_dir_all(&root).unwrap();
            root.canonicalize().unwrap()
        };
        let (paper, other) = (root.join("paper"), root.join("other"));
        std::fs::create_dir_all(paper.join("sections").join(SHARED_MARK)).unwrap();
        std::fs::create_dir_all(other.join(SHARED_MARK)).unwrap();
        std::fs::create_dir_all(other.join("figures")).unwrap();
        assert_eq!(shared_below(&paper), [paper.join("sections")]);
        std::os::unix::fs::symlink(other.join("figures"), paper.join("figures")).unwrap();
        let mut found = shared_below(&paper);
        found.sort();
        assert_eq!(found, [other, paper.join("sections")]);
        std::fs::remove_dir_all(root).unwrap();
    }
}
