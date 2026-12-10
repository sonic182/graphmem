//! How the client and the server reach each other: a Unix domain socket on
//! Linux and macOS, and TCP on 127.0.0.1 (with a token, see `daemon`) on
//! Windows. `GRAPHMEM_SERVER_TRANSPORT=tcp` selects TCP on Unix as well, for
//! tests; it is not a supported setting.

use std::{
    fmt, io,
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use super::{ServerError, ServerInfo, ServerPaths};

#[cfg(unix)]
use std::{
    ffi::{c_int, c_short},
    os::{
        fd::AsRawFd,
        unix::{
            fs::PermissionsExt,
            net::{UnixListener, UnixStream},
        },
    },
    sync::mpsc,
    thread,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Unix,
    Tcp,
}

impl fmt::Display for Kind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Unix => "unix",
            Self::Tcp => "tcp",
        })
    }
}

impl Kind {
    pub fn selected() -> Result<Self, ServerError> {
        let default = if cfg!(unix) { Self::Unix } else { Self::Tcp };
        match std::env::var("GRAPHMEM_SERVER_TRANSPORT").as_deref() {
            Err(_) => Ok(default),
            Ok("tcp") => Ok(Self::Tcp),
            Ok("unix") if cfg!(unix) => Ok(Self::Unix),
            Ok(other) => Err(ServerError::Failed(format!(
                "unsupported GRAPHMEM_SERVER_TRANSPORT {other:?}"
            ))),
        }
    }
}

pub enum Stream {
    Tcp(TcpStream),
    #[cfg(unix)]
    Unix(UnixStream),
}

impl Stream {
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Self::Tcp(stream) => stream.set_read_timeout(timeout),
            #[cfg(unix)]
            Self::Unix(stream) => stream.set_read_timeout(timeout),
        }
    }

    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Self::Tcp(stream) => stream.set_write_timeout(timeout),
            #[cfg(unix)]
            Self::Unix(stream) => stream.set_write_timeout(timeout),
        }
    }
}

impl io::Read for Stream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Tcp(stream) => stream.read(buffer),
            #[cfg(unix)]
            Self::Unix(stream) => stream.read(buffer),
        }
    }
}

impl io::Write for Stream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        match self {
            Self::Tcp(stream) => stream.write(buffer),
            #[cfg(unix)]
            Self::Unix(stream) => stream.write(buffer),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Tcp(stream) => stream.flush(),
            #[cfg(unix)]
            Self::Unix(stream) => stream.flush(),
        }
    }
}

#[cfg(all(unix, any(target_os = "linux", target_os = "android")))]
type Nfds = std::ffi::c_ulong;
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
type Nfds = std::ffi::c_uint;

#[cfg(unix)]
#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

#[cfg(unix)]
unsafe extern "C" {
    fn poll(fds: *mut PollFd, count: Nfds, timeout_ms: c_int) -> c_int;
}

#[cfg(unix)]
const POLLIN: c_short = 1;

pub enum Listener {
    Tcp(TcpListener),
    #[cfg(unix)]
    Unix(UnixListener),
}

impl Listener {
    /// Binds with owner-only access where the platform has it (a `0600` socket;
    /// TCP binds an ephemeral port on 127.0.0.1) and returns the endpoint to
    /// publish. `accept` never blocks.
    #[cfg_attr(not(unix), allow(unused_variables))]
    pub fn bind(kind: Kind, paths: &ServerPaths) -> io::Result<(Self, String)> {
        match kind {
            Kind::Tcp => {
                let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
                listener.set_nonblocking(true)?;
                let endpoint = listener.local_addr()?.to_string();
                Ok((Self::Tcp(listener), endpoint))
            }
            #[cfg(unix)]
            Kind::Unix => {
                let listener = UnixListener::bind(&paths.socket)?;
                std::fs::set_permissions(&paths.socket, std::fs::Permissions::from_mode(0o600))?;
                listener.set_nonblocking(true)?;
                Ok((
                    Self::Unix(listener),
                    paths.socket.to_string_lossy().into_owned(),
                ))
            }
            #[cfg(not(unix))]
            Kind::Unix => Err(unsupported_unix()),
        }
    }

    /// Returns when a connection is waiting, a signal arrives, or `timeout` passes.
    #[cfg(unix)]
    pub fn wait(&self, timeout: Duration) {
        let fd = match self {
            Self::Tcp(listener) => listener.as_raw_fd(),
            Self::Unix(listener) => listener.as_raw_fd(),
        };
        let mut entry = PollFd {
            fd,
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

    /// std has no readiness wait for a listener on Windows, so the accept loop
    /// sleeps a few milliseconds between non-blocking accepts. That costs
    /// connections a few ms of latency and an idle server almost no CPU.
    #[cfg(not(unix))]
    pub fn wait(&self, timeout: Duration) {
        std::thread::sleep(timeout.min(Duration::from_millis(5)));
    }

    pub fn accept(&self) -> io::Result<Option<Stream>> {
        let accepted = match self {
            Self::Tcp(listener) => listener.accept().map(|(stream, _)| {
                stream
                    .set_nodelay(true)
                    .and_then(|()| stream.set_nonblocking(false))
                    .map(|()| Stream::Tcp(stream))
            }),
            #[cfg(unix)]
            Self::Unix(listener) => listener.accept().map(|(stream, _)| {
                // Some platforms hand the accepted socket the listener's mode.
                stream.set_nonblocking(false).map(|()| Stream::Unix(stream))
            }),
        };
        match accepted {
            Ok(stream) => stream.map(Some),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(error) => Err(error),
        }
    }
}

#[cfg(not(unix))]
fn unsupported_unix() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "Unix domain sockets are not available on this platform",
    )
}

/// Connects to a running server. `timeout` bounds the connect and every read
/// and write on the connection; `None` waits indefinitely (a first `embed` can
/// load the model).
pub fn connect(info: &ServerInfo, timeout: Option<Duration>) -> io::Result<Stream> {
    let stream = match info.transport {
        Kind::Tcp => Stream::Tcp(connect_tcp(&info.endpoint, timeout)?),
        #[cfg(unix)]
        Kind::Unix => Stream::Unix(connect_unix(&info.endpoint, timeout)?),
        #[cfg(not(unix))]
        Kind::Unix => return Err(unsupported_unix()),
    };
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    Ok(stream)
}

/// Only loopback addresses are ever dialled, whatever the file says.
fn connect_tcp(endpoint: &str, timeout: Option<Duration>) -> io::Result<TcpStream> {
    let address: SocketAddr = endpoint
        .parse()
        .ok()
        .filter(|address: &SocketAddr| address.ip() == IpAddr::V4(Ipv4Addr::LOCALHOST))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("the server endpoint {endpoint:?} is not 127.0.0.1:<port>"),
            )
        })?;
    let stream = match timeout {
        None => TcpStream::connect(address)?,
        Some(timeout) => TcpStream::connect_timeout(&address, timeout)?,
    };
    stream.set_nodelay(true)?;
    Ok(stream)
}

#[cfg(unix)]
fn connect_unix(endpoint: &str, timeout: Option<Duration>) -> io::Result<UnixStream> {
    match timeout {
        None => UnixStream::connect(endpoint),
        Some(timeout) => {
            // A full accept backlog blocks connect, and std has no deadline for it.
            let (sender, receiver) = mpsc::channel();
            let endpoint = endpoint.to_owned();
            thread::spawn(move || {
                let _ = sender.send(UnixStream::connect(endpoint));
            });
            receiver
                .recv_timeout(timeout)
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "connecting timed out"))?
        }
    }
}
