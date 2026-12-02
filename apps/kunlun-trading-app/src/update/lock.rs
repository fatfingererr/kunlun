//! `.update/app.lock`: one running App per installation directory; `.update/apply.lock`: one apply
//! step at a time.
//!
//! At start the App creates `.update/` and takes an exclusive lock on `.update/app.lock` without
//! waiting (`File::try_lock`: `flock(LOCK_EX | LOCK_NB)` on Unix, `LockFileEx` with
//! `LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY` on Windows), and keeps the file open for
//! as long as it runs. The operating system releases the lock when the process ends, however it
//! ends, so the apply step knows that the old App is gone once it can take the lock itself.
//!
//! The standard library opens files without handle inheritance (`O_CLOEXEC` on Unix, no
//! `bInheritHandle` on Windows), so a process the App starts never holds a copy of the lock's
//! handle, and the lock ends with the App even while such a process still runs.
//!
//! A directory where `.update/` cannot be created or the lock file cannot be opened is not writable
//! ([`LockError::NotWritable`]); a lock held elsewhere means another App runs from the same
//! directory ([`LockError::Held`]); a file system without locks is [`LockError::Unsupported`].
//!
//! The apply step holds `.update/apply.lock` from its start to its end ([`AppLock::acquire_apply`]),
//! and waits for `app.lock` ([`AppLock::wait`]) before it moves a file, keeping it while it moves
//! them. A start of the App that finds an update interrupted takes `apply.lock` too before it undoes
//! anything: when it cannot, the apply step is still running.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::layout::InstallLayout;

/// A held lock of a lock file in `.update/` (`app.lock` or `apply.lock`); released when dropped or
/// when the process ends.
#[derive(Debug)]
pub struct AppLock {
    _file: File,
    path: PathBuf,
}

/// Why the lock was not taken.
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    /// `.update/` or the lock file cannot be created.
    #[error("{} is not writable: {source}", path.display())]
    NotWritable {
        /// What could not be created
        path: PathBuf,
        /// The error
        #[source]
        source: io::Error,
    },
    /// Another process holds the lock.
    #[error("{} is held by another process", path.display())]
    Held {
        /// The lock file
        path: PathBuf,
    },
    /// The lock could not be taken for another reason (a file system without locks).
    #[error("cannot lock {}: {source}", path.display())]
    Unsupported {
        /// The lock file
        path: PathBuf,
        /// The error
        #[source]
        source: io::Error,
    },
}

/// Why [`AppLock::wait`] returned without the lock.
#[derive(Debug, thiserror::Error)]
pub enum WaitError {
    /// Another process held the lock for the whole time.
    #[error("the lock was still held after {0:?}")]
    TimedOut(Duration),
    /// The lock cannot be taken at all.
    #[error(transparent)]
    Lock(LockError),
}

impl AppLock {
    /// Creates `.update/` and takes the lock of `app.lock` without waiting.
    pub fn acquire(layout: &InstallLayout) -> Result<Self, LockError> {
        Self::acquire_file(layout, layout.lock_file())
    }

    /// Creates `.update/` and takes the lock of `apply.lock` without waiting.
    pub fn acquire_apply(layout: &InstallLayout) -> Result<Self, LockError> {
        Self::acquire_file(layout, layout.apply_lock_file())
    }

    /// Takes the lock of `app.lock`, trying again every `poll` while another process holds it, for at
    /// most `timeout`.
    pub fn wait(layout: &InstallLayout, timeout: Duration, poll: Duration) -> Result<Self, WaitError> {
        let started = Instant::now();
        loop {
            match Self::acquire(layout) {
                Ok(lock) => {
                    return Ok(lock);
                }
                Err(LockError::Held { .. }) => {
                    if started.elapsed() >= timeout {
                        return Err(WaitError::TimedOut(timeout));
                    }
                    std::thread::sleep(poll);
                }
                Err(e) => {
                    return Err(WaitError::Lock(e));
                }
            }
        }
    }

    fn acquire_file(layout: &InstallLayout, path: PathBuf) -> Result<Self, LockError> {
        let dir = layout.update_dir();
        fs::create_dir_all(&dir).map_err(|source| LockError::NotWritable {
            path: dir.clone(),
            source,
        })?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|source| LockError::NotWritable {
                path: path.clone(),
                source,
            })?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file, path }),
            Err(TryLockError::WouldBlock) => Err(LockError::Held { path }),
            Err(TryLockError::Error(source)) => Err(LockError::Unsupported { path, source }),
        }
    }

    /// The lock file.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_lock_per_installation_directory() {
        let dir = tempfile::tempdir().unwrap();
        let layout = InstallLayout::new(dir.path());
        let lock = AppLock::acquire(&layout).unwrap();
        assert_eq!(lock.path(), layout.lock_file());
        assert!(layout.update_dir().is_dir());
        // A second App in the same directory (another handle, as another process has) is refused.
        assert!(matches!(AppLock::acquire(&layout), Err(LockError::Held { .. })));
        drop(lock);
        let again = AppLock::acquire(&layout).unwrap();
        // The apply step's lock is another one.
        let apply = AppLock::acquire_apply(&layout).unwrap();
        assert_eq!(apply.path(), layout.apply_lock_file());
        assert!(matches!(AppLock::acquire_apply(&layout), Err(LockError::Held { .. })));
        drop(apply);
        // Another directory has its own lock.
        let other = tempfile::tempdir().unwrap();
        let _elsewhere = AppLock::acquire(&InstallLayout::new(other.path())).unwrap();
        drop(again);
    }

    #[test]
    fn waiting_for_the_lock_ends_when_it_is_released_or_after_the_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let layout = InstallLayout::new(dir.path());
        let held = AppLock::acquire(&layout).unwrap();
        let started = Instant::now();
        let err = AppLock::wait(&layout, Duration::from_millis(250), Duration::from_millis(20)).unwrap_err();
        assert!(matches!(err, WaitError::TimedOut(_)), "{err:?}");
        assert!(started.elapsed() >= Duration::from_millis(250));
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            drop(held);
        });
        let lock = AppLock::wait(&layout, Duration::from_secs(10), Duration::from_millis(20)).unwrap();
        assert!(started.elapsed() < Duration::from_secs(10));
        releaser.join().unwrap();
        drop(lock);
        let file = dir.path().join("not-a-directory");
        fs::write(&file, b"x").unwrap();
        let err = AppLock::wait(
            &InstallLayout::new(&file),
            Duration::from_secs(1),
            Duration::from_millis(10),
        )
        .unwrap_err();
        assert!(matches!(err, WaitError::Lock(LockError::NotWritable { .. })), "{err:?}");
    }

    #[test]
    fn a_directory_that_cannot_hold_update_is_not_writable() {
        let dir = tempfile::tempdir().unwrap();
        // A file where the installation directory should be: nothing can be created inside it.
        let file = dir.path().join("not-a-directory");
        fs::write(&file, b"x").unwrap();
        let err = AppLock::acquire(&InstallLayout::new(&file)).unwrap_err();
        assert!(matches!(err, LockError::NotWritable { .. }), "{err:?}");
    }

    /// A child process started while the lock is held does not keep it after the lock is dropped:
    /// the lock file's handle is not inherited.
    #[test]
    fn a_child_process_does_not_inherit_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let layout = InstallLayout::new(dir.path());
        let lock = AppLock::acquire(&layout).unwrap();
        let mut child = sleeper().spawn().expect("a console child process starts");
        drop(lock);
        let retaken = AppLock::acquire(&layout);
        let _ = child.kill();
        let _ = child.wait();
        assert!(retaken.is_ok(), "the child kept the lock: {:?}", retaken.err());
    }

    /// A console process that waits a few seconds without a window.
    fn sleeper() -> std::process::Command {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            /// `CREATE_NO_WINDOW`: no console window of its own.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let mut c = std::process::Command::new("ping");
            c.args(["-n", "6", "127.0.0.1"]).creation_flags(CREATE_NO_WINDOW);
            c.stdout(std::process::Stdio::null());
            c
        }
        #[cfg(not(windows))]
        {
            let mut c = std::process::Command::new("sleep");
            c.arg("5");
            c
        }
    }
}
