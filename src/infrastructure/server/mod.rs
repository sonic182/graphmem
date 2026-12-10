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
#[cfg(unix)]
mod process;
pub mod protocol;
#[cfg(unix)]
mod remote;
#[cfg(unix)]
mod transport;

#[cfg(unix)]
pub use lifecycle::{StartOutcome, StopOutcome, run, start, status, stop};
pub use protocol::{Client, Embedded, Hello, PROTOCOL_VERSION, TextKind};
#[cfg(unix)]
pub use remote::RemoteEmbedder;

#[derive(Debug, Error)]
pub enum ServerError {
    #[error("server i/o failed: {0}")]
    Io(#[from] io::Error),
    #[error("server protocol error: {0}")]
    Protocol(String),
    #[error("frame of {0} bytes exceeds the 8 MiB limit")]
    FrameTooLarge(usize),
    #[error("the server closed the connection without answering")]
    Closed,
    #[error("server refused the request: {0}")]
    Remote(String),
    #[error("the embedding server is not running")]
    NotRunning,
    #[error("{0}")]
    Failed(String),
}

impl ServerError {
    /// Whether the error means that no server is (any longer) behind the socket.
    #[cfg(unix)]
    pub(crate) fn server_is_gone(&self) -> bool {
        match self {
            Self::Closed => true,
            Self::Io(error) => matches!(
                error.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::ConnectionRefused
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::UnexpectedEof
            ),
            _ => false,
        }
    }
}

#[cfg(unix)]
impl ServerError {
    /// Whether the socket is missing or refuses, as opposed to hanging up.
    pub(crate) fn socket_is_dead(&self) -> bool {
        matches!(self, Self::Io(error) if matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
        ))
    }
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

impl ServerPaths {
    /// Unix socket paths are limited to about 104 bytes, counting the terminator.
    pub fn check_socket_path(&self) -> Result<(), ServerError> {
        let length = self.socket.as_os_str().len();
        if length > 100 {
            return Err(ServerError::Failed(format!(
                "the socket path is {length} bytes, too long for a Unix socket; \
                 use a shorter GRAPHMEM_HOME ({})",
                self.socket.display()
            )));
        }
        Ok(())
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
