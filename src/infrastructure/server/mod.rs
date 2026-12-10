//! An optional resident process that computes embeddings so each CLI call does
//! not reload the model. It owns no data: the database, scopes and locks stay
//! in the calling process.

use std::{
    io,
    path::{Path, PathBuf},
};

use thiserror::Error;

mod daemon;
mod info;
mod lifecycle;
mod process;
pub mod protocol;
mod remote;
mod transport;

pub use info::ServerInfo;
pub use lifecycle::{StartOutcome, StopOutcome, run, start, status, stop};
pub use protocol::{Client, Embedded, Hello, PROTOCOL_VERSION, TextKind};
pub use remote::RemoteEmbedder;
pub use transport::{Kind, Stream};

#[derive(Debug, Error)]
pub enum ServerError {
    #[error("server i/o failed: {0}")]
    Io(#[from] io::Error),
    #[error("server protocol error: {0}")]
    Protocol(String),
    #[error("frame of {0} bytes exceeds the size limit")]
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
    /// Whether the error means that no server is (any longer) behind the endpoint.
    pub(crate) fn server_is_gone(&self) -> bool {
        match self {
            Self::Closed => true,
            Self::Io(error) => matches!(
                error.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::InvalidInput
                    | io::ErrorKind::ConnectionRefused
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::UnexpectedEof
            ),
            _ => false,
        }
    }
}

impl ServerError {
    /// Whether the connection broke under a request, as opposed to a timeout
    /// or a refusal. Which I/O error a hang-up shows as depends on the platform
    /// (on macOS even setting a socket option on a closed connection fails), so
    /// any I/O failure other than a timeout counts.
    pub(crate) fn connection_lost(&self) -> bool {
        match self {
            Self::Closed => true,
            Self::Io(error) => !matches!(
                error.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ),
            _ => false,
        }
    }

    /// Whether the endpoint is missing, not a loopback address or refuses, as opposed to
    /// hanging up.
    pub(crate) fn endpoint_is_dead(&self) -> bool {
        matches!(self, Self::Io(error) if matches!(
            error.kind(),
            io::ErrorKind::NotFound
                | io::ErrorKind::InvalidInput
                | io::ErrorKind::ConnectionRefused
        ))
    }
}

/// Where the server keeps its files, all inside the data directory.
#[derive(Debug, Clone)]
pub struct ServerPaths {
    pub dir: PathBuf,
    pub info: PathBuf,
    pub socket: PathBuf,
    pub lock: PathBuf,
    pub log: PathBuf,
}

impl ServerPaths {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            dir: data_dir.to_owned(),
            info: data_dir.join("server.json"),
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

/// Opens a connection to the server that `server.json` names. The token is
/// not sent until the client says `hello`.
pub fn connect(
    paths: &ServerPaths,
    timeout: Option<std::time::Duration>,
) -> Result<Client<Stream>, ServerError> {
    let info = ServerInfo::read(paths)?;
    let stream = transport::connect(&info, timeout)?;
    Ok(Client::with_token(stream, info.token))
}

/// Why a running server cannot serve this configuration, or `None` when it can:
/// the same protocol, gmem version, backend, model and revision.
pub(crate) fn mismatch(
    hello: &Hello,
    ours: &crate::infrastructure::config::EmbeddingConfig,
) -> Option<String> {
    let version = env!("CARGO_PKG_VERSION");
    Some(if hello.protocol != PROTOCOL_VERSION {
        format!(
            "it speaks protocol {} and this gmem speaks {PROTOCOL_VERSION}",
            hello.protocol
        )
    } else if hello.version != version {
        format!("it is gmem {} and this is {version}", hello.version)
    } else if hello.backend != ours.backend {
        if hello.backend.is_empty() {
            format!(
                "it reports an unknown backend and this command uses {}",
                ours.backend
            )
        } else {
            format!(
                "it uses the {} backend and this command uses {}",
                hello.backend, ours.backend
            )
        }
    } else if (&hello.model, &hello.revision) != (&ours.model, &ours.revision) {
        format!(
            "it serves {}@{} and this command is configured for {}@{}",
            hello.model, hello.revision, ours.model, ours.revision
        )
    } else {
        return None;
    })
}
