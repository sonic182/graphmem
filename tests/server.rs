#![cfg(unix)]

use std::{
    fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Command, Output},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use graphmem::infrastructure::{
    config::{ConfigOverrides, embedding_config},
    embedding::Embedder,
    model_cache::ModelCache,
    server::{self, PROTOCOL_VERSION, ServerPaths, TextKind},
};

struct Home {
    dir: PathBuf,
}

impl Home {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("gmem-server-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self { dir }
    }

    fn paths(&self) -> ServerPaths {
        ServerPaths::new(&self.dir)
    }

    fn gmem_with(&self, envs: &[(&str, &str)], args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_gmem"))
            .args(args)
            .env("GRAPHMEM_HOME", &self.dir)
            .envs(envs.iter().copied())
            .output()
            .expect("gmem runs")
    }

    fn gmem(&self, args: &[&str]) -> Output {
        self.gmem_with(&[], args)
    }

    fn server_pid(&self) -> Option<u32> {
        fs::read_to_string(self.dir.join("server.pid"))
            .ok()?
            .trim()
            .parse()
            .ok()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let pid = self.server_pid();
        let _ = self.gmem(&["server", "stop"]);
        if let Some(pid) = pid.filter(|pid| alive(*pid)) {
            let _ = Command::new("kill").arg(pid.to_string()).status();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "timed out: {what}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("gmem exits normally")
}

fn raw_exchange(home: &Home, bytes: &[u8]) -> (String, bool) {
    let mut stream = UnixStream::connect(home.paths().socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream.write_all(bytes).unwrap();
    let mut header = [0u8; 4];
    stream.read_exact(&mut header).unwrap();
    let mut payload = vec![0u8; u32::from_be_bytes(header) as usize];
    stream.read_exact(&mut payload).unwrap();
    let mut rest = Vec::new();
    let closed = stream.read_to_end(&mut rest).is_ok_and(|_| rest.is_empty());
    (String::from_utf8(payload).unwrap(), closed)
}

fn frame(json: &str) -> Vec<u8> {
    let mut bytes = (json.len() as u32).to_be_bytes().to_vec();
    bytes.extend_from_slice(json.as_bytes());
    bytes
}

#[test]
fn start_status_and_stop_manage_the_server_files() {
    let home = Home::new();
    let paths = home.paths();

    assert_eq!(code(&home.gmem(&["server", "status"])), 3);

    let started = home.gmem(&["server", "start"]);
    assert_eq!(code(&started), 0, "{started:?}");
    assert!(stdout(&started).starts_with("started: pid "));
    let pid = home.server_pid().expect("pid file is written");
    for path in [&paths.pid, &paths.socket] {
        let mode = fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{}", path.display());
    }

    let status = home.gmem(&["server", "status"]);
    assert_eq!(code(&status), 0);
    assert!(stdout(&status).contains(&format!("pid: {pid}")));

    let again = home.gmem(&["server", "start"]);
    assert_eq!(code(&again), 0);
    assert!(stdout(&again).starts_with("already running: "));
    assert_eq!(home.server_pid(), Some(pid));

    let stopped = home.gmem(&["server", "stop"]);
    assert_eq!(code(&stopped), 0, "{stopped:?}");
    assert_eq!(code(&home.gmem(&["server", "status"])), 3);
    assert!(!paths.pid.exists() && !paths.socket.exists());
    wait_until("the server process exits", || !alive(pid));
    assert_eq!(code(&home.gmem(&["server", "stop"])), 0);
}

#[test]
fn start_replaces_the_files_of_a_dead_server() {
    let home = Home::new();
    let paths = home.paths();
    let mut child = Command::new("true").spawn().unwrap();
    let dead_pid = child.id();
    child.wait().unwrap();
    fs::write(&paths.pid, format!("{dead_pid}\n")).unwrap();
    drop(std::os::unix::net::UnixListener::bind(&paths.socket).unwrap());
    assert!(paths.socket.exists());

    assert_eq!(code(&home.gmem(&["server", "start"])), 0);
    let pid = home.server_pid().unwrap();
    assert_ne!(pid, dead_pid);
    assert!(alive(pid));
    assert_eq!(code(&home.gmem(&["server", "status"])), 0);
}

#[test]
fn an_idle_server_exits_and_removes_its_files() {
    let home = Home::new();
    let envs = [("GRAPHMEM_SERVER_IDLE_SECS", "1")];
    assert_eq!(code(&home.gmem_with(&envs, &["server", "start"])), 0);
    let pid = home.server_pid().unwrap();
    let paths = home.paths();
    wait_until("the idle server exits", || {
        !paths.pid.exists() && !paths.socket.exists() && !alive(pid)
    });
}

#[test]
fn the_protocol_reports_hello_and_survives_bad_frames() {
    let home = Home::new();
    let envs = [("GRAPHMEM_EMBEDDING_MODEL", "test/model-one")];
    assert_eq!(code(&home.gmem_with(&envs, &["server", "start"])), 0);
    let paths = home.paths();

    let mut client = server::connect(&paths, Some(Duration::from_secs(5))).unwrap();
    let hello = client.hello().unwrap();
    assert_eq!(hello.protocol, PROTOCOL_VERSION);
    assert_eq!(hello.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(hello.pid, home.server_pid().unwrap());
    assert_eq!(hello.model, "test/model-one");
    assert_eq!(hello.revision, "main");
    assert_eq!(hello.dimensions, None);
    assert_eq!(hello.token_limit, None);

    let oversized = ((8 * 1024 * 1024 + 1) as u32).to_be_bytes();
    let (answer, closed) = raw_exchange(&home, &oversized);
    assert!(
        answer.contains(r#""type":"error""#) && answer.contains("exceeds"),
        "{answer}"
    );
    assert!(closed);

    let (answer, closed) = raw_exchange(&home, &frame(r#"{"protocol":1,"op":"explode"}"#));
    assert!(answer.contains(r#""type":"error""#), "{answer}");
    assert!(closed);

    let (answer, _) = raw_exchange(&home, &frame(r#"{"protocol":99,"op":"ping"}"#));
    assert!(answer.contains("unsupported protocol"), "{answer}");

    server::connect(&paths, Some(Duration::from_secs(5)))
        .unwrap()
        .ping()
        .unwrap();
}

#[test]
fn restart_picks_up_a_changed_model() {
    let home = Home::new();
    let one = [("GRAPHMEM_EMBEDDING_MODEL", "test/model-one")];
    let two = [("GRAPHMEM_EMBEDDING_MODEL", "test/model-two")];
    assert_eq!(code(&home.gmem_with(&one, &["server", "start"])), 0);

    let refused = home.gmem_with(&two, &["server", "start"]);
    assert_eq!(code(&refused), 1);
    assert!(String::from_utf8_lossy(&refused.stderr).contains("gmem server restart"));

    let restarted = home.gmem_with(&two, &["server", "restart"]);
    assert_eq!(code(&restarted), 0, "{restarted:?}");
    let hello = server::connect(&home.paths(), Some(Duration::from_secs(5)))
        .unwrap()
        .hello()
        .unwrap();
    assert_eq!(hello.model, "test/model-two");
}

#[test]
fn concurrent_clients_are_all_answered() {
    let home = Home::new();
    assert_eq!(code(&home.gmem(&["server", "start"])), 0);
    let paths = home.paths();
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let paths = paths.clone();
            thread::spawn(move || {
                let mut client = server::connect(&paths, Some(Duration::from_secs(10))).unwrap();
                for _ in 0..20 {
                    client.ping().unwrap();
                    client.hello().unwrap();
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
}

/// Needs a cached model: set GRAPHMEM_EMBEDDING_CACHE_DIR to a cache that
/// holds the configured one, as the default model is not downloaded here.
#[test]
fn served_embeddings_match_the_in_process_embedder() {
    let Some(cache_dir) = std::env::var_os("GRAPHMEM_EMBEDDING_CACHE_DIR") else {
        eprintln!("skipped: GRAPHMEM_EMBEDDING_CACHE_DIR is not set");
        return;
    };
    let home = Home::new();
    let mut config = embedding_config(&home.dir, &ConfigOverrides::default()).unwrap();
    config.backend = "cpu".to_owned();
    if !ModelCache::new(&config).has_files(&["config.json", "tokenizer.json", "model.safetensors"])
    {
        eprintln!(
            "skipped: the model is not cached in {}",
            Path::new(&cache_dir).display()
        );
        return;
    }
    let envs = [("GRAPHMEM_EMBEDDING_BACKEND", "cpu")];
    assert_eq!(code(&home.gmem_with(&envs, &["server", "start"])), 0);
    let embedder = Embedder::load(&config).unwrap();
    let documents = ["retry queue", "a longer document about transport retries"];

    let mut client = server::connect(&home.paths(), None).unwrap();
    let served = client.embed(TextKind::Document, &documents).unwrap();
    assert_eq!(
        served.vectors,
        embedder.embed_documents(&documents).unwrap()
    );
    let query = client.embed(TextKind::Query, &["where is retry"]).unwrap();
    assert_eq!(
        query.vectors,
        vec![embedder.embed_query("where is retry").unwrap()]
    );
    assert_eq!(
        client.hello().unwrap().dimensions,
        Some(served.vectors[0].len())
    );
}
