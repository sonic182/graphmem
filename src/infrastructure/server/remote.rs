//! An embedding model that lives in the server. Whenever the server cannot be
//! used, the same texts are embedded in-process, so results never depend on it.

use std::{
    cell::{Cell, OnceCell, RefCell},
    io,
    path::Path,
    time::{Duration, Instant},
};

use crate::infrastructure::{
    config::EmbeddingConfig,
    embedding::{Embedder, EmbeddingError, EmbeddingModel},
};

use super::{
    Client, Hello, PROTOCOL_VERSION, ServerError, ServerPaths, TextKind,
    protocol::{ASSUMED_DIMENSIONS, JSON_BYTES_PER_VALUE, MAX_EMBED_TEXTS, MAX_FRAME_BYTES},
    transport::{self, Stream},
};

const CONNECT_TIMEOUT: Duration = Duration::from_millis(200);
const HELLO_TIMEOUT: Duration = Duration::from_secs(2);
/// An `embed` may wait for a busy server or for a model to load.
const EMBED_TIMEOUT: Duration = Duration::from_secs(600);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Texts sent before the server has said how large its vectors are.
const PROBE_TEXTS: usize = 16;
/// Raw text bytes per request, far below the frame limit even after JSON escaping.
const MAX_REQUEST_TEXT_BYTES: usize = 1024 * 1024;
const BATCH_SIZE: usize = 16;
/// How long a process that lost the server embeds in-process before it looks
/// for the server again.
const BACKOFF: Duration = Duration::from_secs(30);

pub struct RemoteEmbedder {
    config: EmbeddingConfig,
    paths: ServerPaths,
    link: RefCell<Link>,
    backoff: Duration,
    skip_server_until: Cell<Option<Instant>>,
    last_notice: RefCell<Option<String>>,
    local: OnceCell<Box<Embedder>>,
    notices: RefCell<Vec<String>>,
}

#[derive(Default)]
struct Link {
    client: Option<Client<Stream>>,
    dimensions: Option<usize>,
}

/// `GRAPHMEM_SERVER=off` keeps every command in-process; anything else lets a
/// running server be used.
fn bypassed() -> bool {
    std::env::var("GRAPHMEM_SERVER").is_ok_and(|value| value.eq_ignore_ascii_case("off"))
}

impl RemoteEmbedder {
    /// `None` when the server is bypassed, embeddings are disabled, or no
    /// socket exists to try.
    pub fn discover(config: &EmbeddingConfig, data_dir: &Path) -> Option<Self> {
        if bypassed() || !config.enabled {
            return None;
        }
        let paths = ServerPaths::new(&std::path::absolute(data_dir).ok()?);
        paths
            .socket
            .exists()
            .then(|| Self::new(config.clone(), paths))
    }

    fn new(config: EmbeddingConfig, paths: ServerPaths) -> Self {
        Self {
            config,
            paths,
            link: RefCell::default(),
            backoff: BACKOFF,
            skip_server_until: Cell::new(None),
            last_notice: RefCell::default(),
            local: OnceCell::new(),
            notices: RefCell::default(),
        }
    }

    pub fn batch_size(&self) -> usize {
        self.local
            .get()
            .map_or(BATCH_SIZE, |local| local.batch_size())
    }

    /// Returns and clears the notices gathered since the last call: server
    /// truncation warnings and why the server stopped being used.
    pub fn take_warnings(&self) -> Vec<String> {
        let mut warnings = self.notices.take();
        warnings.extend(
            self.local
                .get()
                .and_then(|local| local.take_truncation_warning()),
        );
        let mut seen = Vec::new();
        warnings.retain(|warning| {
            let new = !seen.contains(warning);
            seen.push(warning.clone());
            new
        });
        warnings
    }

    fn server_is_skipped(&self) -> bool {
        self.skip_server_until
            .get()
            .is_some_and(|until| Instant::now() < until)
    }

    fn embed(&self, kind: TextKind, texts: &[&str]) -> Result<Vec<Vec<f32>>, EmbeddingError> {
        if !self.server_is_skipped() {
            match self.embed_remote(kind, texts) {
                Ok(vectors) => {
                    self.skip_server_until.set(None);
                    self.last_notice.take();
                    return Ok(vectors);
                }
                Err(error) => self.give_up_for_now(&error),
            }
        }
        let local = match self.local.get() {
            Some(local) => local,
            None => {
                let embedder = Embedder::load(&self.config)?;
                self.local.get_or_init(|| Box::new(embedder))
            }
        };
        match kind {
            TextKind::Query => texts.iter().map(|text| local.embed_query(text)).collect(),
            TextKind::Document => local.embed_documents(texts),
        }
    }

    /// Embeds in-process until the back-off ends, then looks for the server
    /// again. A server that is not there is not worth a warning, and a request
    /// too large to send only costs this call its server.
    fn give_up_for_now(&self, error: &ServerError) {
        if matches!(error, ServerError::FrameTooLarge(_)) {
            return;
        }
        self.skip_server_until
            .set(Some(Instant::now() + self.backoff));
        if error.socket_is_dead() {
            return;
        }
        let message = format!(
            "embedding server not used: {}; embedding in-process instead",
            describe(error)
        );
        if self.last_notice.replace(Some(message.clone())).as_ref() != Some(&message) {
            self.notices.borrow_mut().push(message);
        }
    }

    fn embed_remote(&self, kind: TextKind, texts: &[&str]) -> Result<Vec<Vec<f32>>, ServerError> {
        let mut vectors = Vec::with_capacity(texts.len());
        let mut start = 0;
        while start < texts.len() {
            let end = start + self.chunk_len(&texts[start..]);
            let reply = self.request(kind, &texts[start..end])?;
            if reply.vectors.len() != end - start {
                return Err(ServerError::Protocol(format!(
                    "the server returned {} vectors for {} texts",
                    reply.vectors.len(),
                    end - start
                )));
            }
            if let Some(vector) = reply.vectors.first() {
                self.link.borrow_mut().dimensions = Some(vector.len());
            }
            let mut notices = self.notices.borrow_mut();
            for warning in reply.warnings {
                if !notices.contains(&warning) {
                    notices.push(warning);
                }
            }
            vectors.extend(reply.vectors);
            start = end;
        }
        Ok(vectors)
    }

    /// How many leading texts fit one request and its reply.
    fn chunk_len(&self, texts: &[&str]) -> usize {
        let limit = match self.link.borrow().dimensions {
            Some(dimensions) => {
                let per_text = dimensions.max(1) * JSON_BYTES_PER_VALUE;
                (MAX_FRAME_BYTES / per_text).clamp(1, MAX_EMBED_TEXTS)
            }
            None => PROBE_TEXTS.min(MAX_FRAME_BYTES / (ASSUMED_DIMENSIONS * JSON_BYTES_PER_VALUE)),
        };
        let mut bytes = 0;
        let mut count = 0;
        for text in texts.iter().take(limit) {
            if count > 0 && bytes + text.len() > MAX_REQUEST_TEXT_BYTES {
                break;
            }
            bytes += text.len();
            count += 1;
        }
        count
    }

    /// Sends one request, once more on a fresh connection if the server hung
    /// up: it closes connections that stay silent for a few seconds.
    fn request(&self, kind: TextKind, texts: &[&str]) -> Result<super::Embedded, ServerError> {
        let mut link = self.link.borrow_mut();
        let mut retried = false;
        loop {
            let client = match link.client.as_mut() {
                Some(client) => client,
                None => {
                    let (client, dimensions) = self.open()?;
                    link.dimensions = link.dimensions.or(dimensions);
                    link.client.insert(client)
                }
            };
            match client.embed(kind, texts) {
                Ok(reply) => return Ok(reply),
                Err(error) if matches!(error, ServerError::Remote(_)) => return Err(error),
                Err(error) => {
                    link.client = None;
                    if retried || !error.server_is_gone() {
                        return Err(error);
                    }
                    retried = true;
                }
            }
        }
    }

    /// A connection to a server that serves exactly this configuration, and
    /// the vector size it reported.
    fn open(&self) -> Result<(Client<Stream>, Option<usize>), ServerError> {
        let stream = transport::connect(&self.paths, Some(CONNECT_TIMEOUT))?;
        stream.set_read_timeout(Some(HELLO_TIMEOUT))?;
        let mut client = Client::new(stream);
        let hello = client.hello().map_err(|error| {
            if error.server_is_gone() {
                ServerError::Failed(
                    "the server is busy: it closed the connection during the handshake".to_owned(),
                )
            } else {
                error
            }
        })?;
        self.check(&hello)?;
        client.stream().set_read_timeout(Some(EMBED_TIMEOUT))?;
        client.stream().set_write_timeout(Some(WRITE_TIMEOUT))?;
        Ok((client, hello.dimensions))
    }

    fn check(&self, hello: &Hello) -> Result<(), ServerError> {
        let ours = &self.config;
        let reason = if hello.protocol != PROTOCOL_VERSION {
            format!(
                "it speaks protocol {} and this gmem speaks {PROTOCOL_VERSION}",
                hello.protocol
            )
        } else if hello.version != env!("CARGO_PKG_VERSION") {
            format!(
                "it is gmem {} and this is {}",
                hello.version,
                env!("CARGO_PKG_VERSION")
            )
        } else if hello.backend != ours.backend {
            format!(
                "it uses the {} backend and this command uses {}",
                hello.backend, ours.backend
            )
        } else if (&hello.model, &hello.revision) != (&ours.model, &ours.revision) {
            format!(
                "it serves {}@{} and this command is configured for {}@{}",
                hello.model, hello.revision, ours.model, ours.revision
            )
        } else {
            return Ok(());
        };
        Err(ServerError::Failed(format!(
            "{reason}; run `gmem server restart` to make them match"
        )))
    }
}

fn describe(error: &ServerError) -> String {
    match error {
        ServerError::Io(error)
            if matches!(
                error.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ) =>
        {
            "timed out waiting for the embedding server".to_owned()
        }
        _ => error.to_string(),
    }
}

impl EmbeddingModel for RemoteEmbedder {
    fn model_name(&self) -> &str {
        &self.config.model
    }

    fn revision(&self) -> &str {
        &self.config.revision
    }

    fn embed_query(&self, query: &str) -> Result<Vec<f32>, EmbeddingError> {
        single(self.embed(TextKind::Query, &[query])?)
    }

    fn embed_document(&self, document: &str) -> Result<Vec<f32>, EmbeddingError> {
        single(self.embed(TextKind::Document, &[document])?)
    }

    fn embed_documents(&self, documents: &[&str]) -> Result<Vec<Vec<f32>>, EmbeddingError> {
        self.embed(TextKind::Document, documents)
    }
}

fn single(mut vectors: Vec<Vec<f32>>) -> Result<Vec<f32>, EmbeddingError> {
    vectors.pop().ok_or(EmbeddingError::EmptyEmbedding)
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        os::unix::net::UnixListener,
        sync::{Arc, Mutex},
        thread,
    };

    use super::*;
    use crate::infrastructure::server::protocol::{
        Embedded, Request, Response, parse_request, read_frame, write_frame,
    };

    const DIMENSIONS: usize = 2;

    /// Answers `hello` and `embed` with vectors derived from the text, and
    /// hangs up after the first `embed` of each connection, as the real
    /// server does with a connection that stays silent.
    fn fake_server(paths: &ServerPaths, model: &str) -> Arc<Mutex<Vec<usize>>> {
        let listener = UnixListener::bind(&paths.socket).unwrap();
        let batches = Arc::new(Mutex::new(Vec::new()));
        let seen = batches.clone();
        let model = model.to_owned();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let (model, seen) = (model.clone(), seen.clone());
                thread::spawn(move || {
                    while let Ok(Some(frame)) = read_frame(&mut stream) {
                        let (response, hang_up) = match parse_request(&frame).unwrap() {
                            Request::Embed { texts, .. } => {
                                seen.lock().unwrap().push(texts.len());
                                let vectors = texts
                                    .iter()
                                    .map(|text| vec![text.len() as f32; DIMENSIONS])
                                    .collect();
                                let warnings = vec!["truncated".to_owned()];
                                (Response::Embedded(Embedded { vectors, warnings }), true)
                            }
                            _ => (
                                Response::Hello(Hello {
                                    protocol: PROTOCOL_VERSION,
                                    version: env!("CARGO_PKG_VERSION").to_owned(),
                                    pid: 0,
                                    model: model.clone(),
                                    revision: "main".to_owned(),
                                    backend: "auto".to_owned(),
                                    dimensions: None,
                                    token_limit: None,
                                    uptime_secs: 0,
                                    idle_secs: 0,
                                }),
                                false,
                            ),
                        };
                        write_frame(&mut stream, &response).unwrap();
                        if hang_up {
                            return;
                        }
                    }
                });
            }
        });
        batches
    }

    fn embedder(dir: &Path, model: &str) -> RemoteEmbedder {
        let mut config = crate::infrastructure::config::embedding_config(
            dir,
            &crate::infrastructure::config::ConfigOverrides::default(),
        )
        .unwrap();
        config.model = model.to_owned();
        config.cache_dir = dir.join("models");
        config.hub.endpoint = "http://127.0.0.1:1".to_owned();
        RemoteEmbedder::new(config, ServerPaths::new(dir))
    }

    fn test_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gr{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn batches_reconnect_after_a_hang_up_and_a_lost_server_is_found_again_after_the_back_off() {
        let dir = test_dir("a");
        let paths = ServerPaths::new(&dir);
        let batches = fake_server(&paths, "test/model");
        let remote = embedder(&dir, "test/model");

        let texts: Vec<String> = (0..600).map(|index| "x".repeat(index % 7 + 1)).collect();
        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        let vectors = remote.embed_documents(&refs).unwrap();
        let expected: Vec<Vec<f32>> = texts
            .iter()
            .map(|text| vec![text.len() as f32; DIMENSIONS])
            .collect();
        assert_eq!(vectors, expected);
        assert_eq!(*batches.lock().unwrap(), [PROBE_TEXTS, 256, 256, 72]);
        assert_eq!(remote.take_warnings(), ["truncated"]);

        let oversized = "x".repeat(9 * 1024 * 1024);
        let error = remote.embed_document(&oversized).unwrap_err();
        assert!(matches!(error, EmbeddingError::Cache(_)), "{error}");
        assert!(remote.take_warnings().is_empty());
        remote.embed_query("x").unwrap();
        remote.take_warnings();

        fs::remove_file(&paths.socket).unwrap();
        let error = remote.embed_query("x").unwrap_err();
        assert!(matches!(error, EmbeddingError::Cache(_)), "{error}");
        assert!(
            remote.take_warnings().is_empty(),
            "a server that is gone is not worth a warning"
        );

        let restarted = fake_server(&paths, "test/model");
        assert!(remote.embed_query("x").is_err());
        assert!(restarted.lock().unwrap().is_empty(), "backing off");
        remote.skip_server_until.set(None);
        remote.embed_query("x").unwrap();
        assert_eq!(*restarted.lock().unwrap(), [1]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn timeouts_are_described_plainly() {
        let timeout = ServerError::Io(io::ErrorKind::WouldBlock.into());
        assert_eq!(
            describe(&timeout),
            "timed out waiting for the embedding server"
        );
    }

    #[test]
    fn a_server_with_another_model_is_refused_with_a_hint() {
        let dir = test_dir("b");
        let batches = fake_server(&ServerPaths::new(&dir), "test/other");
        let remote = embedder(&dir, "test/model");

        assert!(remote.embed_query("x").is_err());
        let warnings = remote.take_warnings();
        assert!(warnings[0].contains("test/other@main"), "{warnings:?}");
        assert!(warnings[0].contains("test/model@main"), "{warnings:?}");
        assert!(warnings[0].contains("gmem server restart"), "{warnings:?}");
        assert!(batches.lock().unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
