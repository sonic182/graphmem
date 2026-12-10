//! Wire protocol of the embedding server: length-prefixed JSON frames (a
//! big-endian `u32` byte count, then one JSON document) over any byte stream.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

use super::ServerError;

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
/// The most an unauthenticated connection may send: a `hello` with its token.
pub const MAX_PREAUTH_FRAME_BYTES: usize = 4 * 1024;
pub const AUTH_REQUIRED: &str =
    "authentication required: the first request must be hello with the token";
pub const INVALID_TOKEN: &str = "invalid token";
/// Most texts one `embed` request may carry; clients split larger batches.
pub const MAX_EMBED_TEXTS: usize = 256;
/// Estimate of the most bytes one embedding value takes in a JSON reply,
/// comma included; only used to refuse requests whose reply cannot fit.
pub const JSON_BYTES_PER_VALUE: usize = 16;
/// Dimensions assumed for the reply-size estimate until the model has loaded.
pub const ASSUMED_DIMENSIONS: usize = 1536;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextKind {
    Query,
    Document,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(
    tag = "op",
    rename_all = "snake_case",
    bound(deserialize = "S: Deserialize<'de>")
)]
pub enum Request<S = String> {
    /// A TCP server requires the first request of a connection to be a
    /// `hello` carrying its token.
    Hello {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<S>,
    },
    Embed {
        kind: TextKind,
        texts: Vec<S>,
    },
    Ping,
    Shutdown,
}

#[derive(Serialize, Deserialize)]
struct Envelope<S = String> {
    protocol: u32,
    #[serde(flatten)]
    request: Request<S>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    pub version: String,
    pub pid: u32,
    pub model: String,
    pub revision: String,
    /// The configured backend (`auto`, `cpu`, `cuda`); empty from older servers.
    #[serde(default)]
    pub backend: String,
    /// `None` until the first `embed` has loaded the model.
    pub dimensions: Option<usize>,
    /// From the cached `config.json`; `None` while it is not cached.
    pub token_limit: Option<usize>,
    pub uptime_secs: u64,
    /// Seconds since the last `embed` or `ping`.
    pub idle_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Embedded {
    pub vectors: Vec<Vec<f32>>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Hello(Hello),
    Embedded(Embedded),
    Pong,
    ShuttingDown,
    Error { message: String },
}

/// The version is checked before the op, so a request from a newer protocol
/// is reported as unsupported rather than as an unknown op.
pub fn parse_request(frame: &[u8]) -> Result<Request, ServerError> {
    #[derive(Deserialize)]
    struct Version {
        protocol: u32,
    }
    let bad = |error: serde_json::Error| ServerError::Protocol(format!("bad request: {error}"));
    let version: Version = serde_json::from_slice(frame).map_err(bad)?;
    if version.protocol != PROTOCOL_VERSION {
        return Err(ServerError::Protocol(format!(
            "unsupported protocol {}; this server speaks {PROTOCOL_VERSION}",
            version.protocol
        )));
    }
    let envelope: Envelope = serde_json::from_slice(frame).map_err(bad)?;
    Ok(envelope.request)
}

pub fn write_frame(writer: &mut impl Write, value: &impl Serialize) -> Result<(), ServerError> {
    let payload = serde_json::to_vec(value)
        .map_err(|error| ServerError::Protocol(format!("cannot encode frame: {error}")))?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(ServerError::FrameTooLarge(payload.len()));
    }
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(&payload);
    writer.write_all(&frame)?;
    writer.flush()?;
    Ok(())
}

/// Returns `None` when the peer closed the stream between frames. A declared
/// length over the limit is rejected before any payload is read.
pub fn read_frame(reader: &mut impl Read) -> Result<Option<Vec<u8>>, ServerError> {
    read_frame_up_to(reader, MAX_FRAME_BYTES)
}

pub fn read_frame_up_to(
    reader: &mut impl Read,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, ServerError> {
    let mut header = [0u8; 4];
    match reader.read_exact(&mut header) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let length = u32::from_be_bytes(header) as usize;
    if length > max_bytes {
        return Err(ServerError::FrameTooLarge(length));
    }
    let mut payload = vec![0u8; length];
    reader.read_exact(&mut payload)?;
    Ok(Some(payload))
}

/// A blocking client over one connection; requests are answered in order.
pub struct Client<S: Read + Write> {
    stream: S,
    token: Option<String>,
    said_hello: bool,
}

impl<S: Read + Write> Client<S> {
    pub fn new(stream: S) -> Self {
        Self::with_token(stream, None)
    }

    /// With a `token`, the first request that is not a `hello` is preceded by
    /// one, which is how a TCP server is told who is asking.
    pub fn with_token(stream: S, token: Option<String>) -> Self {
        Self {
            stream,
            token,
            said_hello: false,
        }
    }

    pub fn stream(&self) -> &S {
        &self.stream
    }

    pub fn stream_mut(&mut self) -> &mut S {
        &mut self.stream
    }

    fn call(&mut self, request: Request<&str>) -> Result<Response, ServerError> {
        write_frame(
            &mut self.stream,
            &Envelope {
                protocol: PROTOCOL_VERSION,
                request,
            },
        )?;
        let frame = read_frame(&mut self.stream)?.ok_or(ServerError::Closed)?;
        match serde_json::from_slice(&frame)
            .map_err(|error| ServerError::Protocol(format!("bad response: {error}")))?
        {
            Response::Error { message } => Err(ServerError::Remote(message)),
            response => Ok(response),
        }
    }

    pub fn hello(&mut self) -> Result<Hello, ServerError> {
        let token = self.token.clone();
        match self.call(Request::Hello {
            token: token.as_deref(),
        })? {
            Response::Hello(hello) => {
                self.said_hello = true;
                Ok(hello)
            }
            other => Err(unexpected("hello", &other)),
        }
    }

    fn greet_if_needed(&mut self) -> Result<(), ServerError> {
        if self.token.is_some() && !self.said_hello {
            self.hello()?;
        }
        Ok(())
    }

    pub fn ping(&mut self) -> Result<(), ServerError> {
        self.greet_if_needed()?;
        match self.call(Request::Ping)? {
            Response::Pong => Ok(()),
            other => Err(unexpected("ping", &other)),
        }
    }

    pub fn embed(&mut self, kind: TextKind, texts: &[&str]) -> Result<Embedded, ServerError> {
        self.greet_if_needed()?;
        match self.call(Request::Embed {
            kind,
            texts: texts.to_vec(),
        })? {
            Response::Embedded(embedded) => Ok(embedded),
            other => Err(unexpected("embed", &other)),
        }
    }

    pub fn shutdown(&mut self) -> Result<(), ServerError> {
        self.greet_if_needed()?;
        match self.call(Request::Shutdown)? {
            Response::ShuttingDown => Ok(()),
            other => Err(unexpected("shutdown", &other)),
        }
    }
}

fn unexpected(op: &str, response: &Response) -> ServerError {
    ServerError::Protocol(format!("unexpected answer to {op}: {response:?}"))
}
