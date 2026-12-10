use std::{
    fs::{File, OpenOptions},
    io,
    path::Path,
};

/// An exclusive advisory lock on a file, shared by every process that locks the
/// same path. It is released when the value is dropped or the process exits.
#[derive(Debug)]
pub struct FileLock {
    _file: File,
}

impl FileLock {
    /// Creates the lock file if needed and waits until the lock is free.
    pub fn exclusive(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)?;
        file.lock()?;
        Ok(Self { _file: file })
    }
}
