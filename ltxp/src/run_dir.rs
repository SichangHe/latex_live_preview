//! Startup and collection share a directory lock. Each preview and its cleanup
//! helper share a second lock, released by the OS even after SIGKILL.
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const LOCK: &str = ".ltxp-lock";

fn private(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| {
        m.is_dir() && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o777 == 0o700
    })
}

fn collect_abandoned(base: &Path) -> io::Result<()> {
    for entry in fs::read_dir(base)?.flatten() {
        let dir = entry.path();
        if !entry.file_name().as_encoded_bytes().starts_with(b"ltxp-") || !private(&dir) {
            continue;
        }
        let path = dir.join(LOCK);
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
            && name == entry.file_name().as_encoded_bytes()
            && path
                .symlink_metadata()
                .is_ok_and(|p| p.ino() == m.ino() && p.dev() == m.dev())
        {
            let _ = fs::remove_dir_all(dir);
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
    let lock = File::create_new(run.join(LOCK))?;
    lock.lock()?;
    (&lock).write_all(run.file_name().expect("run name").as_encoded_bytes())?;
    Ok((run, lock))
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
    File::create(other.join(LOCK))?;
    std::os::unix::fs::symlink(&other, live.with_file_name("ltxp-link"))?;
    drop(first);
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                barrier.wait();
                let (dir, _lock) = create(&parent).expect("start");
                barrier.wait();
                assert!(dir.exists() && live.exists() && !dead.exists());
            });
        }
    });
    assert!(other.exists());
    drop(held);
    fs::remove_dir_all(parent)
}
