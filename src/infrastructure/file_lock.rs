use std::{
    fs::{File, OpenOptions, TryLockError},
    io,
    path::Path,
    time::{Duration, Instant},
};

const POLL: Duration = Duration::from_millis(25);
const NOTICE_AFTER: Duration = Duration::from_secs(1);
const GIVE_UP_AFTER: Duration = Duration::from_secs(600);

/// An exclusive advisory lock on a file, shared by every process that locks the
/// same path. It is released when the value is dropped or the process exits.
#[derive(Debug)]
pub struct FileLock {
    _file: File,
}

impl FileLock {
    /// Creates the lock file if needed and waits until the lock is free. After
    /// a second of waiting it prints `notice` on stderr once; after ten minutes
    /// it fails.
    pub fn exclusive(path: &Path, notice: &str) -> io::Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)?;
        let started = Instant::now();
        let mut noticed = false;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self { _file: file }),
                Err(TryLockError::Error(error)) => return Err(error),
                Err(TryLockError::WouldBlock) => {
                    let waited = started.elapsed();
                    if waited >= GIVE_UP_AFTER {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            format!("gave up {notice} ({})", path.display()),
                        ));
                    }
                    if !noticed && waited >= NOTICE_AFTER {
                        eprintln!("{notice}");
                        noticed = true;
                    }
                    std::thread::sleep(POLL);
                }
            }
        }
    }
}
