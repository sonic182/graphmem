//! How the client and the server reach each other. Only Unix domain sockets
//! exist for now; a TCP transport for Windows replaces this module's body.

use std::{
    ffi::{c_int, c_short},
    io,
    os::{
        fd::AsRawFd,
        unix::{
            fs::PermissionsExt,
            net::{UnixListener, UnixStream},
        },
    },
    path::Path,
    sync::mpsc,
    thread,
    time::Duration,
};

use super::ServerPaths;

pub type Stream = UnixStream;

#[cfg(any(target_os = "linux", target_os = "android"))]
type Nfds = std::ffi::c_ulong;
#[cfg(not(any(target_os = "linux", target_os = "android")))]
type Nfds = std::ffi::c_uint;

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

unsafe extern "C" {
    fn poll(fds: *mut PollFd, count: Nfds, timeout_ms: c_int) -> c_int;
}

const POLLIN: c_short = 1;

pub struct Listener(UnixListener);

impl Listener {
    /// Binds the socket with owner-only permissions; `accept` never blocks.
    pub fn bind(path: &Path) -> io::Result<Self> {
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        Ok(Self(listener))
    }

    /// Returns when a connection is waiting, a signal arrives, or `timeout` passes.
    pub fn wait(&self, timeout: Duration) {
        let mut entry = PollFd {
            fd: self.0.as_raw_fd(),
            events: POLLIN,
            revents: 0,
        };
        let millis = c_int::try_from(timeout.as_millis()).unwrap_or(c_int::MAX);
        // SAFETY: `entry` is one valid pollfd that outlives the call.
        let result = unsafe { poll(&mut entry, 1, millis) };
        if result < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            thread::sleep(timeout);
        }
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

/// Connects to a running server. `timeout` bounds the connect and every read
/// and write on the connection; `None` waits indefinitely (a first `embed` can
/// load the model).
pub fn connect(paths: &ServerPaths, timeout: Option<Duration>) -> io::Result<Stream> {
    let stream = match timeout {
        None => UnixStream::connect(&paths.socket)?,
        Some(timeout) => {
            // A full accept backlog blocks connect, and std has no deadline for it.
            let (sender, receiver) = mpsc::channel();
            let socket = paths.socket.clone();
            thread::spawn(move || {
                let _ = sender.send(UnixStream::connect(socket));
            });
            receiver
                .recv_timeout(timeout)
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "connecting timed out"))??
        }
    };
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    Ok(stream)
}
