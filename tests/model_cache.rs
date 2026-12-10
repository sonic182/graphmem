use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

use graphmem::infrastructure::config::{EmbeddingConfig, HubConfig};
use graphmem::infrastructure::model_cache::{ModelCache, ModelCacheError};

const COMMIT: &str = "c1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f901";
const FILES: [&str; 3] = ["config.json", "tokenizer.json", "model.safetensors"];

fn temp_dir(name: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "graphmem-model-cache-{name}-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

fn cache(root: &Path, revision: &str, endpoint: &str, token: Option<&str>) -> ModelCache {
    ModelCache::new(&EmbeddingConfig {
        enabled: true,
        model: "owner/model".to_owned(),
        revision: revision.to_owned(),
        cache_dir: root.to_owned(),
        backend: "cpu".to_owned(),
        batch_size: None,
        hub: HubConfig {
            endpoint: endpoint.to_owned(),
            token: token.map(str::to_owned),
        },
    })
}

#[derive(Clone)]
struct Reply {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: &'static str,
}

#[derive(Debug, Clone, PartialEq)]
struct Seen {
    path: String,
    authorization: Option<String>,
}

struct Server {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Server {
    fn start(handler: impl Fn(&str, u16) -> Reply + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let (path, authorization) = read_request(&stream);
                let reply = handler(&path, port);
                log.lock().unwrap().push(Seen {
                    path,
                    authorization,
                });
                let mut head = format!(
                    "HTTP/1.1 {} OK\r\nContent-Length: {}\r\nConnection: close\r\n",
                    reply.status,
                    reply.body.len()
                );
                for (name, value) in &reply.headers {
                    head.push_str(&format!("{name}: {value}\r\n"));
                }
                let _ = stream.write_all(format!("{head}\r\n{}", reply.body).as_bytes());
            }
        });
        Self { port, seen }
    }

    fn endpoint(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

fn read_request(stream: &TcpStream) -> (String, Option<String>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let path = line.split_whitespace().nth(1).unwrap().to_owned();
    let mut authorization = None;
    loop {
        line.clear();
        reader.read_line(&mut line).unwrap();
        if line.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("authorization")
        {
            authorization = Some(value.trim().to_owned());
        }
    }
    (path, authorization)
}

fn ok(body: &'static str, headers: Vec<(&'static str, String)>) -> Reply {
    Reply {
        status: 200,
        headers,
        body,
    }
}

#[test]
fn reads_an_existing_hub_cache_without_network() {
    let root = temp_dir("offline");
    let repo = root.join("models--owner--model");
    fs::create_dir_all(repo.join("refs")).unwrap();
    fs::create_dir_all(repo.join("blobs")).unwrap();
    fs::create_dir_all(repo.join("snapshots").join(COMMIT)).unwrap();
    fs::write(repo.join("refs/main"), COMMIT).unwrap();
    for (index, file) in FILES.iter().enumerate() {
        let blob = repo.join("blobs").join(format!("etag{index}"));
        let link = repo.join("snapshots").join(COMMIT).join(file);
        fs::write(&blob, file).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(format!("../../blobs/etag{index}"), &link).unwrap();
        #[cfg(not(unix))]
        fs::copy(&blob, &link).unwrap();
    }

    for revision in ["main", COMMIT] {
        let cache = cache(&root, revision, "http://127.0.0.1:9", None);
        assert!(cache.has_files(&FILES));
        for file in FILES {
            assert_eq!(fs::read_to_string(cache.file(file).unwrap()).unwrap(), file);
        }
    }
    let missing = cache(&root, "main", "http://127.0.0.1:9", None);
    assert!(matches!(
        missing.cached_file("vocab.txt"),
        Err(ModelCacheError::NotCached(_))
    ));
    assert!(missing.file("vocab.txt").is_err());
}

#[test]
fn downloads_through_redirects_into_the_hub_layout_once() {
    let root = temp_dir("download");
    let server = Server::start(|path, port| match path {
        "/owner/model/resolve/main/model.safetensors" => Reply {
            status: 302,
            headers: vec![
                ("X-Repo-Commit", COMMIT.to_owned()),
                ("X-Linked-Etag", "\"abc123\"".to_owned()),
                ("Location", format!("http://localhost:{port}/cdn/blob")),
            ],
            body: "",
        },
        "/cdn/blob" => ok("weights", vec![("ETag", "\"cdn-etag\"".to_owned())]),
        _ => Reply {
            status: 404,
            headers: vec![],
            body: "",
        },
    });
    let cache = cache(&root, "main", &server.endpoint(), Some("secret"));

    let path = cache.file("model.safetensors").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "weights");
    let repo = root.join("models--owner--model");
    assert_eq!(
        path,
        repo.join("snapshots")
            .join(COMMIT)
            .join("model.safetensors")
    );
    assert_eq!(fs::read_to_string(repo.join("refs/main")).unwrap(), COMMIT);
    assert_eq!(
        fs::read_to_string(repo.join("blobs/abc123")).unwrap(),
        "weights"
    );
    #[cfg(unix)]
    assert_eq!(
        fs::read_link(&path).unwrap(),
        Path::new("../../blobs/abc123")
    );
    assert!(!repo.join("blobs/abc123.incomplete").exists());

    let seen = server.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].authorization.as_deref(), Some("Bearer secret"));
    assert_eq!(
        seen[1].authorization, None,
        "token must not follow a cross-host redirect"
    );

    assert_eq!(cache.file("model.safetensors").unwrap(), path);
    assert_eq!(
        server.seen().len(),
        2,
        "second call must be served from cache"
    );
}

#[test]
fn pinned_commit_skips_refs_and_failures_leave_nothing_behind() {
    let root = temp_dir("pinned");
    let server = Server::start(|path, _| {
        if path.ends_with("/config.json") {
            ok("{}", vec![("ETag", "W/\"deadbeef\"".to_owned())])
        } else {
            Reply {
                status: 500,
                headers: vec![],
                body: "boom",
            }
        }
    });
    let cache = cache(&root, COMMIT, &server.endpoint(), None);

    let path = cache.file("config.json").unwrap();
    let repo = root.join("models--owner--model");
    assert_eq!(
        path,
        repo.join("snapshots").join(COMMIT).join("config.json")
    );
    assert_eq!(
        fs::read_to_string(repo.join("blobs/deadbeef")).unwrap(),
        "{}"
    );
    assert!(!repo.join("refs").exists());

    let error = cache.file("tokenizer.json").unwrap_err();
    assert!(matches!(error, ModelCacheError::Status { status: 500, .. }));
    assert!(error.to_string().contains("/tokenizer.json"));
    assert!(
        !repo
            .join("snapshots")
            .join(COMMIT)
            .join("tokenizer.json")
            .exists()
    );
    let leftovers = fs::read_dir(repo.join("blobs")).unwrap().count();
    assert_eq!(leftovers, 2, "only the config blob and its lock remain");
}
