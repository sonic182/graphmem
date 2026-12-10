//! How the client and the server reach each other. Only Unix domain sockets
//! exist for now; a TCP transport for Windows replaces this module's body.

use std::{
    io,
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::Path,
    time::Duration,
};

use super::ServerPaths;

pub type Stream = UnixStream;

pub struct Listener(UnixListener);

impl Listener {
    /// Binds the socket with owner-only permissions; `accept` never blocks.
    pub fn bind(path: &Path) -> io::Result<Self> {
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        Ok(Self(listener))
    }

    pub fn accept(&self) -> io::Result<Option<Stream>> {
        match self.0.accept() {
            Ok((stream, _)) => {
                // Some platforms hand the accepted socket the listener's mode.
                stream.set_nonblocking(false)?;
                Ok(Some(stream))
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(error) => Err(error),
        }
    }
}

/// Connects to a running server. `timeout` bounds every read and write on the
/// connection; `None` waits indefinitely (a first `embed` can load the model).
pub fn connect(paths: &ServerPaths, timeout: Option<Duration>) -> io::Result<Stream> {
    let stream = UnixStream::connect(&paths.socket)?;
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    Ok(stream)
}
