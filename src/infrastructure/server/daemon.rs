//! The serving loop: accepts connections, answers requests, and exits on
//! `shutdown`, SIGTERM/SIGINT, or after a period without requests.

use std::{
    sync::{
        Mutex, PoisonError,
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
        Embedded, Hello, PROTOCOL_VERSION, Request, Response, TextKind, parse_request, read_frame,
        write_frame,
    },
    transport::{Listener, Stream},
};

const DEFAULT_IDLE: Duration = Duration::from_secs(300);
const ACCEPT_POLL: Duration = Duration::from_millis(50);
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(60);
const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONNECTIONS: usize = 16;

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

    fn embed(&self, kind: TextKind, texts: &[String]) -> Result<Embedded, String> {
        if !self.config.enabled {
            return Err("embeddings are disabled in the server's configuration".to_owned());
        }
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
        }
        .map_err(|error| error.to_string())?;
        if let Some(vector) = vectors.first() {
            self.dimensions.store(vector.len(), Ordering::Relaxed);
        }
        Ok(Embedded {
            vectors,
            warnings: embedder.take_truncation_warning().into_iter().collect(),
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

/// Serves until a stop is requested or the server has been idle too long.
pub fn serve(listener: Listener, config: EmbeddingConfig) -> Result<(), ServerError> {
    let state = std::sync::Arc::new(State {
        config,
        idle: idle_timeout(),
        embedder: Mutex::new(None),
        dimensions: AtomicUsize::new(0),
        started: Instant::now(),
        last_activity_ms: AtomicU64::new(0),
        in_flight: AtomicUsize::new(0),
        connections: AtomicUsize::new(0),
    });
    while !STOP.load(Ordering::Relaxed) {
        if state.in_flight.load(Ordering::SeqCst) == 0 && state.idle_for() >= state.idle {
            tracing::info!(
                idle_secs = state.idle.as_secs(),
                "embedding server idle; exiting"
            );
            break;
        }
        match listener.accept() {
            Ok(Some(stream)) => {
                let state = state.clone();
                thread::Builder::new()
                    .name("gmem-server-connection".to_owned())
                    .spawn(move || connection(&state, stream))?;
            }
            Ok(None) => thread::sleep(ACCEPT_POLL),
            Err(error) => {
                tracing::warn!(%error, "accepting a connection failed");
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

fn connection(state: &State, mut stream: Stream) {
    let _connection = Counted::new(&state.connections);
    if state.connections.load(Ordering::SeqCst) > MAX_CONNECTIONS {
        let busy = Response::Error {
            message: "server busy: too many connections".to_owned(),
        };
        let _ = write_frame(&mut stream, &busy);
        return;
    }
    if stream.set_read_timeout(Some(CONNECTION_TIMEOUT)).is_err()
        || stream.set_write_timeout(Some(CONNECTION_TIMEOUT)).is_err()
    {
        return;
    }
    loop {
        let request = match read_frame(&mut stream) {
            Ok(Some(frame)) => parse_request(&frame),
            Ok(None) | Err(ServerError::Io(_)) => return,
            Err(error) => Err(error),
        };
        let request = match request {
            Ok(request) => request,
            Err(error) => {
                let _ = write_frame(
                    &mut stream,
                    &Response::Error {
                        message: error.to_string(),
                    },
                );
                return;
            }
        };
        let stopping = matches!(request, Request::Shutdown);
        let response = {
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

/// An answer too large for one frame is replaced by an error the client can act on.
fn write_response(stream: &mut Stream, response: Response) -> Result<(), ServerError> {
    match write_frame(stream, &response) {
        Err(ServerError::Protocol(message)) => write_frame(
            stream,
            &Response::Error {
                message: format!("{message}; send fewer texts per request"),
            },
        ),
        result => result,
    }
}
