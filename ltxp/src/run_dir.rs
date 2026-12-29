//! Startup and collection share a directory lock. Each preview and its cleanup
//! helper share a second lock, released by the OS even after SIGKILL.
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub fn marker(run: &Path) -> PathBuf {
    run.with_file_name(format!(
        ".{}.lock",
        run.file_name().expect("run name").to_string_lossy()
    ))
}

fn identity(run: &Path) -> io::Result<String> {
    let m = run.symlink_metadata()?;
    Ok(format!("ltxp {} {}", m.dev(), m.ino()))
}

fn private(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| {
        m.is_dir() && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o777 == 0o700
    })
}

#[expect(clippy::disallowed_methods, reason = "holds its lock and has compared its identity")]
fn collect_abandoned(base: &Path) -> io::Result<()> {
    for entry in fs::read_dir(base)?.flatten() {
        let dir = entry.path();
        if !entry.file_name().as_encoded_bytes().starts_with(b"ltxp-") || !private(&dir) {
            continue;
        }
        let path = marker(&dir);
        let Ok(lock) = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
        else {
            continue;
        };
        let mut name = Vec::new();
        if lock.try_lock().is_ok()
            && let Ok(m) = lock.metadata()
            && m.is_file()
            && m.uid() == unsafe { libc::geteuid() }
            && m.nlink() == 1
            && (&lock).take(256).read_to_end(&mut name).is_ok()
            && identity(&dir).is_ok_and(|id| name == id.as_bytes())
            && path
                .symlink_metadata()
                .is_ok_and(|p| p.ino() == m.ino() && p.dev() == m.dev())
            && fs::remove_dir_all(dir).is_ok()
        {
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}

pub fn create(parent: &Path) -> io::Result<(PathBuf, File)> {
    let base = parent
        .canonicalize()?
        .join(format!(".ltxp-{}", unsafe { libc::geteuid() }));
    let mut builder = fs::DirBuilder::new();
    builder.mode(0o700);
    if let Err(e) = builder.create(&base)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e);
    }
    if !private(&base) {
        return Err(io::Error::other(format!(
            "{} must be a private directory owned by this user",
            base.display()
        )));
    }
    let startup = File::open(&base)?;
    startup.lock()?;
    collect_abandoned(&base)?;
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let run = base.join(format!("ltxp-{}-{stamp}", std::process::id()));
    builder.create(&run)?;
    let lock = File::create_new(marker(&run))?;
    lock.lock()?;
    (&lock).write_all(identity(&run)?.as_bytes())?;
    Ok((run, lock))
}

/// Parallel tests can fork with inherited descriptors until exec. Establish
/// that all copies have closed before testing a nonblocking collection.
#[cfg(test)]
pub fn wait_for_release(run: &Path) -> io::Result<()> {
    let file = File::open(marker(run))?;
    let start = std::time::Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return file.unlock(),
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
            Err(std::fs::TryLockError::WouldBlock) => {
                assert!(
                    start.elapsed() < std::time::Duration::from_secs(5),
                    "run lock still held"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }
}

#[test]
fn unrelated_folder_survives() -> std::io::Result<()> {
    let base = std::env::temp_dir().join(format!("ltxp-test-{}", std::process::id()));
    fs::create_dir(&base)?;
    let other = base.join("ltxp-123-456");
    fs::DirBuilder::new().mode(0o700).create(&other)?;
    fs::File::create(other.join(".cleanup-on-restart"))?;
    assert!(
        std::process::Command::new("mkfifo")
            .arg(other.join("ev"))
            .status()?
            .success()
    );
    collect_abandoned(&base)?;
    let survived = other.exists();
    fs::remove_dir_all(base)?;
    assert!(survived);
    Ok(())
}

#[test]
fn simultaneous_starts() -> io::Result<()> {
    let parent = std::env::temp_dir().join(format!("ltxp-starts-{}", std::process::id()));
    fs::create_dir(&parent)?;
    let (dead, first) = create(&parent)?;
    let (live, held) = create(&parent)?;
    assert!(dead.exists());
    let other = live.with_file_name("ltxp-123-456");
    fs::DirBuilder::new().mode(0o700).create(&other)?;
    // A replacement at a previously marked path has a different identity.
    let (replaced, original) = create(&parent)?;
    fs::rename(&replaced, replaced.with_file_name("moved"))?;
    fs::DirBuilder::new().mode(0o700).create(&replaced)?;
    drop(original);
    File::create(marker(&other))?;
    std::os::unix::fs::symlink(&other, live.with_file_name("ltxp-link"))?;
    // Only the helper retains the original lock when the two servers start.
    let mut helper = std::process::Command::new("cat")
        .stdin(std::process::Stdio::piped())
        .stdout(first)
        .spawn()?;
    let barrier = std::sync::Barrier::new(2);
    let start = || {
        barrier.wait();
        create(&parent)
    };
    let (one, two) = std::thread::scope(|scope| {
        let peer = scope.spawn(start);
        (start(), peer.join().expect("second startup"))
    });
    let (one, _one_lock) = one?;
    let (two, _two_lock) = two?;
    assert!(dead.exists() && one.exists() && two.exists());
    assert!(replaced.exists());
    helper.wait()?;
    wait_for_release(&dead)?;
    let _next = create(&parent)?;
    assert!(!dead.exists() && one.exists() && two.exists() && live.exists() && other.exists());
    drop(held);
    fs::remove_dir_all(parent)
}
