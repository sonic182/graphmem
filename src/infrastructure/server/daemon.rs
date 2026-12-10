//! The serving loop: accepts connections, answers requests, and exits on
//! `shutdown`, SIGTERM/SIGINT, or after a period without requests.

use std::{
    io::{self, Read},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use crate::infrastructure::{
    config::EmbeddingConfig,
    embedding::{Embedder, cached_token_limit},
};

use super::{
    ServerError,
    protocol::{
        Embedded, Hello, JSON_BYTES_PER_VALUE, MAX_EMBED_TEXTS, MAX_FRAME_BYTES, PROTOCOL_VERSION,
        Request, Response, TextKind, parse_request, read_frame, write_frame,
    },
    transport::{Listener, Stream},
};

const DEFAULT_IDLE: Duration = Duration::from_secs(300);
const ACCEPT_POLL: Duration = Duration::from_millis(50);
/// A connection may sit silent this long between requests.
const IDLE_CONNECTION: Duration = Duration::from_secs(5);
/// Once a frame has started, all of it must arrive within this long.
const FRAME_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
/// Connections that may use every op.
const MAX_CONNECTIONS: usize = 16;
/// Extra connections that may only use hello, ping and shutdown, so a full
/// server can still be inspected and stopped.
const CONTROL_RESERVE: usize = 4;
/// Dimensions assumed for the reply-size estimate until the model has loaded.
const ASSUMED_DIMENSIONS: usize = 1536;
const LOG_INTERVAL: Duration = Duration::from_secs(1);

static STOP: AtomicBool = AtomicBool::new(false);

/// Idle limit before the server exits. `GRAPHMEM_SERVER_IDLE_SECS` overrides
/// it for tests only; it is not a supported setting.
fn idle_timeout() -> Duration {
    std::env::var("GRAPHMEM_SERVER_IDLE_SECS")
        .ok()
        .and_then(|value| value.parse().ok())
        .map_or(DEFAULT_IDLE, Duration::from_secs)
}

pub fn install_signal_handlers() {
    unsafe extern "C" {
        fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
    }
    extern "C" fn request_stop(_: i32) {
        STOP.store(true, Ordering::Relaxed);
    }
    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;
    // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
    unsafe {
        signal(SIGINT, request_stop);
        signal(SIGTERM, request_stop);
    }
}

struct State {
    config: EmbeddingConfig,
    idle: Duration,
    embedder: Mutex<Option<Embedder>>,
    dimensions: AtomicUsize,
    started: Instant,
    last_activity_ms: AtomicU64,
    in_flight: AtomicUsize,
    connections: AtomicUsize,
}

impl State {
    fn touch(&self) {
        let now = self.started.elapsed().as_millis() as u64;
        self.last_activity_ms.store(now, Ordering::Relaxed);
    }

    fn idle_for(&self) -> Duration {
        let last = Duration::from_millis(self.last_activity_ms.load(Ordering::Relaxed));
        self.started.elapsed().saturating_sub(last)
    }

    fn hello(&self) -> Hello {
        Hello {
            protocol: PROTOCOL_VERSION,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            pid: std::process::id(),
            model: self.config.model.clone(),
            revision: self.config.revision.clone(),
            dimensions: Some(self.dimensions.load(Ordering::Relaxed)).filter(|&count| count > 0),
            token_limit: cached_token_limit(&self.config),
            uptime_secs: self.started.elapsed().as_secs(),
            idle_secs: self.idle_for().as_secs(),
        }
    }

    fn dispatch(&self, request: Request) -> Response {
        match request {
            Request::Hello => Response::Hello(self.hello()),
            Request::Ping => Response::Pong,
            Request::Shutdown => Response::ShuttingDown,
            Request::Embed { kind, texts } => self
                .embed(kind, &texts)
                .map_or_else(|message| Response::Error { message }, Response::Embedded),
        }
    }

    /// Rejects a request before computing whatever its reply could not hold.
    fn check_reply_fits(&self, texts: usize) -> Result<(), String> {
        if texts > MAX_EMBED_TEXTS {
            return Err(format!(
                "{texts} texts in one request; send at most {MAX_EMBED_TEXTS}"
            ));
        }
        let dimensions = match self.dimensions.load(Ordering::Relaxed) {
            0 => ASSUMED_DIMENSIONS,
            known => known,
        };
        let per_text = dimensions * JSON_BYTES_PER_VALUE;
        if texts * per_text > MAX_FRAME_BYTES {
            return Err(format!(
                "{texts} texts of {dimensions} dimensions do not fit one reply; send at most {} per request",
                MAX_FRAME_BYTES / per_text
            ));
        }
        Ok(())
    }

    fn embed(&self, kind: TextKind, texts: &[String]) -> Result<Embedded, String> {
        if !self.config.enabled {
            return Err("embeddings are disabled in the server's configuration".to_owned());
        }
        self.check_reply_fits(texts.len())?;
        let mut slot = self.embedder.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_none() {
            let embedder = Embedder::load(&self.config).map_err(|error| error.to_string())?;
            *slot = Some(embedder);
        }
        let embedder = slot.as_ref().expect("embedder was just loaded");
        let vectors = match kind {
            TextKind::Query => texts
                .iter()
                .map(|text| embedder.embed_query(text))
                .collect(),
            TextKind::Document => {
                let documents: Vec<&str> = texts.iter().map(String::as_str).collect();
                embedder.embed_documents(&documents)
            }
        };
        let warnings = embedder.take_truncation_warning();
        let vectors = vectors.map_err(|error| error.to_string())?;
        if let Some(vector) = vectors.first() {
            self.dimensions.store(vector.len(), Ordering::Relaxed);
        }
        Ok(Embedded {
            vectors,
            warnings: warnings.into_iter().collect(),
        })
    }
}

/// Counts something for as long as it lives.
struct Counted<'a>(&'a AtomicUsize);

impl<'a> Counted<'a> {
    fn new(counter: &'a AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self(counter)
    }
}

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// An admitted connection; frees its place when the connection thread ends.
struct ConnectionSlot(Arc<State>);

impl Drop for ConnectionSlot {
    fn drop(&mut self) {
        self.0.connections.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Lets a repeating failure through once per interval.
struct LogLimiter(Option<Instant>);

impl LogLimiter {
    fn ready(&mut self) -> bool {
        let due = self.0.is_none_or(|last| last.elapsed() >= LOG_INTERVAL);
        if due {
            self.0 = Some(Instant::now());
        }
        due
    }
}

/// Serves until a stop is requested or the server has been idle too long.
pub fn serve(listener: Listener, config: EmbeddingConfig) -> Result<(), ServerError> {
    let state = Arc::new(State {
        config,
        idle: idle_timeout(),
        embedder: Mutex::new(None),
        dimensions: AtomicUsize::new(0),
        started: Instant::now(),
        last_activity_ms: AtomicU64::new(0),
        in_flight: AtomicUsize::new(0),
        connections: AtomicUsize::new(0),
    });
    let mut errors = LogLimiter(None);
    while !STOP.load(Ordering::Relaxed) {
        if state.in_flight.load(Ordering::SeqCst) == 0 && state.idle_for() >= state.idle {
            tracing::info!(
                idle_secs = state.idle.as_secs(),
                "embedding server idle; exiting"
            );
            break;
        }
        listener.wait(ACCEPT_POLL);
        match listener.accept() {
            Ok(Some(stream)) => admit(&state, stream, &mut errors),
            Ok(None) => {}
            Err(error) => {
                if errors.ready() {
                    tracing::warn!(%error, "accepting a connection failed");
                }
                thread::sleep(ACCEPT_POLL);
            }
        }
    }
    drop(listener);
    let drain_started = Instant::now();
    while state.in_flight.load(Ordering::SeqCst) > 0 && drain_started.elapsed() < DRAIN_TIMEOUT {
        thread::sleep(ACCEPT_POLL);
    }
    Ok(())
}

/// Counts the connection before any thread exists, so a flood cannot spawn
/// unbounded threads, and a failed spawn only costs that connection.
fn admit(state: &Arc<State>, mut stream: Stream, errors: &mut LogLimiter) {
    let previous = state.connections.fetch_add(1, Ordering::SeqCst);
    let slot = ConnectionSlot(state.clone());
    if previous >= MAX_CONNECTIONS + CONTROL_RESERVE {
        let _ = stream.set_write_timeout(Some(Duration::from_millis(100)));
        let _ = write_frame(&mut stream, &busy());
        return;
    }
    let reserved = previous >= MAX_CONNECTIONS;
    let state = state.clone();
    let spawned = thread::Builder::new()
        .name("gmem-server-connection".to_owned())
        .spawn(move || connection(&state, stream, reserved, slot));
    if let Err(error) = spawned
        && errors.ready()
    {
        tracing::warn!(%error, "cannot start a connection thread");
    }
}

fn busy() -> Response {
    Response::Error {
        message: "server busy: too many connections".to_owned(),
    }
}

/// Reads with a deadline that starts as the idle limit and, once the first
/// byte of a frame arrives, becomes the time the whole frame may take.
struct Deadline<'a> {
    stream: &'a mut Stream,
    deadline: Instant,
    started: bool,
}

impl Read for Deadline<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining < Duration::from_millis(1) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(remaining))?;
        let count = self.stream.read(buffer)?;
        if count > 0 && !self.started {
            self.started = true;
            self.deadline = Instant::now() + FRAME_TIMEOUT;
        }
        Ok(count)
    }
}

fn read_request(stream: &mut Stream) -> Result<Option<Vec<u8>>, ServerError> {
    read_frame(&mut Deadline {
        stream,
        deadline: Instant::now() + IDLE_CONNECTION,
        started: false,
    })
}

fn error_frame(message: impl Into<String>) -> Response {
    Response::Error {
        message: message.into(),
    }
}

fn connection(state: &State, mut stream: Stream, reserved: bool, _slot: ConnectionSlot) {
    if stream.set_write_timeout(Some(WRITE_TIMEOUT)).is_err() {
        return;
    }
    loop {
        let request = match read_request(&mut stream) {
            Ok(Some(frame)) => parse_request(&frame),
            Ok(None) | Err(ServerError::Io(_)) => return,
            Err(error) => Err(error),
        };
        let request = match request {
            Ok(request) => request,
            Err(error) => {
                let _ = write_frame(&mut stream, &error_frame(error.to_string()));
                return;
            }
        };
        if STOP.load(Ordering::Relaxed) {
            let _ = write_frame(&mut stream, &error_frame("server is shutting down"));
            return;
        }
        let stopping = matches!(request, Request::Shutdown);
        let response = if reserved && matches!(request, Request::Embed { .. }) {
            busy()
        } else {
            let _in_flight = Counted::new(&state.in_flight);
            let activity = matches!(request, Request::Embed { .. } | Request::Ping);
            let response = state.dispatch(request);
            if activity {
                state.touch();
            }
            response
        };
        if write_response(&mut stream, response).is_err() {
            return;
        }
        if stopping {
            STOP.store(true, Ordering::Relaxed);
            return;
        }
    }
}

/// A reply too large for one frame is replaced by an error the client can act on.
fn write_response(stream: &mut Stream, response: Response) -> Result<(), ServerError> {
    match write_frame(stream, &response) {
        Err(ServerError::FrameTooLarge(size)) => write_frame(
            stream,
            &error_frame(format!(
                "the reply of {size} bytes exceeds the {MAX_FRAME_BYTES} byte limit; send fewer texts per request"
            )),
        ),
        Err(ServerError::Protocol(message)) => write_frame(stream, &error_frame(message)),
        result => result,
    }
}
