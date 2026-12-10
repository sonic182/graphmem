//! An optional resident process that computes embeddings so each CLI call does
//! not reload the model. It owns no data: the database, scopes and locks stay
//! in the calling process.

use std::{
    io,
    path::{Path, PathBuf},
};

use thiserror::Error;

#[cfg(unix)]
mod daemon;
#[cfg(unix)]
mod lifecycle;
pub mod protocol;
#[cfg(unix)]
mod transport;

#[cfg(unix)]
pub use lifecycle::{StartOutcome, StopOutcome, run, start, status, stop};
pub use protocol::{Client, Embedded, Hello, PROTOCOL_VERSION, TextKind};

#[derive(Debug, Error)]
pub enum ServerError {
    #[error("server i/o failed: {0}")]
    Io(#[from] io::Error),
    #[error("server protocol error: {0}")]
    Protocol(String),
    #[error("server refused the request: {0}")]
    Remote(String),
    #[error("the embedding server is not running")]
    NotRunning,
    #[error("{0}")]
    Failed(String),
}

/// Where the server keeps its files, all inside the data directory.
#[derive(Debug, Clone)]
pub struct ServerPaths {
    pub dir: PathBuf,
    pub pid: PathBuf,
    pub socket: PathBuf,
    pub lock: PathBuf,
    pub log: PathBuf,
}

impl ServerPaths {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            dir: data_dir.to_owned(),
            pid: data_dir.join("server.pid"),
            socket: data_dir.join("server.sock"),
            lock: data_dir.join("server.lock"),
            log: data_dir.join("server.log"),
        }
    }
}

/// Opens a connection to a running server.
#[cfg(unix)]
pub fn connect(
    paths: &ServerPaths,
    timeout: Option<std::time::Duration>,
) -> Result<Client<transport::Stream>, ServerError> {
    Ok(Client::new(transport::connect(paths, timeout)?))
}
