use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

use graphmem::infrastructure::{
    config::{ConfigOverrides, embedding_config},
    embedding::Embedder,
    file_lock::FileLock,
    model_cache::ModelCache,
    server::{self, Kind, PROTOCOL_VERSION, ServerInfo, ServerPaths, TextKind},
};

struct Home {
    dir: PathBuf,
}

impl Home {
    /// Short on purpose: a Unix socket path must stay under about 100 bytes.
    fn new() -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("gs{}-{id}", std::process::id()));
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
            .env_remove("GRAPHMEM_EMBEDDING_CACHE_DIR")
            .envs(envs.iter().copied())
            .output()
            .expect("gmem runs")
    }

    fn gmem(&self, args: &[&str]) -> Output {
        self.gmem_with(&[], args)
    }

    fn info(&self) -> Option<ServerInfo> {
        ServerInfo::read(&self.paths()).ok()
    }

    fn server_pid(&self) -> Option<u32> {
        self.info().map(|info| info.pid)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let pid = self.server_pid();
        let _ = self.gmem(&["server", "stop"]);
        if let Some(pid) = pid.filter(|pid| *pid > 1 && alive(*pid)) {
            kill(pid);
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(unix)]
fn kill(pid: u32) {
    let _ = Command::new("kill").arg(pid.to_string()).status();
}

#[cfg(windows)]
fn alive(pid: u32) -> bool {
    let listing = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .output()
        .expect("tasklist runs");
    String::from_utf8_lossy(&listing.stdout).contains(&format!("\"{pid}\""))
}

#[cfg(windows)]
fn kill(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .output();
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
    let mut client = server::connect(&home.paths(), Some(Duration::from_secs(5))).unwrap();
    let stream = client.stream_mut();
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
    let info = home.info().expect("server.json is written");
    let pid = info.pid;
    assert_eq!(info.protocol, PROTOCOL_VERSION);
    assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
    assert!(info.started_at > 1_700_000_000, "{info:?}");
    assert!(!paths.dir.join("server.json.tmp").exists());
    if cfg!(unix) {
        assert_eq!(info.transport, Kind::Unix);
        assert_eq!(info.endpoint, paths.socket.to_string_lossy());
        assert_eq!(info.token, None);
    } else {
        assert_eq!(info.transport, Kind::Tcp);
    }
    #[cfg(unix)]
    for path in [&paths.info, &paths.socket] {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{}", path.display());
    }

    let status = home.gmem(&["server", "status"]);
    assert_eq!(code(&status), 0);
    assert!(stdout(&status).contains(&format!("pid: {pid}")));
    assert!(stdout(&status).contains(&format!("transport: {}", info.transport)));
    assert!(stdout(&status).contains(&format!("endpoint: {}", info.endpoint)));
    assert!(!stdout(&status).contains("token"));
    assert!(stdout(&status).contains("backend: auto"));

    let again = home.gmem(&["server", "start"]);
    assert_eq!(code(&again), 0);
    assert!(stdout(&again).starts_with("already running: "));
    assert_eq!(home.server_pid(), Some(pid));

    let stopped = home.gmem(&["server", "stop"]);
    assert_eq!(code(&stopped), 0, "{stopped:?}");
    assert_eq!(code(&home.gmem(&["server", "status"])), 3);
    assert!(!paths.info.exists() && !paths.socket.exists());
    wait_until("the server process exits", || !alive(pid));
    assert_eq!(code(&home.gmem(&["server", "stop"])), 0);
}

fn dead_pid() -> u32 {
    let mut child = Command::new(env!("CARGO_BIN_EXE_gmem"))
        .arg("--help")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    child.wait().unwrap();
    pid
}

#[test]
fn start_replaces_the_files_of_a_dead_server() {
    let home = Home::new();
    let paths = home.paths();
    let dead_pid = dead_pid();
    let closed_port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    ServerInfo::new(
        dead_pid,
        PROTOCOL_VERSION,
        Kind::Tcp,
        format!("127.0.0.1:{closed_port}"),
        Some("stale".to_owned()),
    )
    .write(&paths)
    .unwrap();
    #[cfg(unix)]
    {
        drop(std::os::unix::net::UnixListener::bind(&paths.socket).unwrap());
        assert!(paths.socket.exists());
    }

    assert_eq!(code(&home.gmem(&["server", "start"])), 0);
    let pid = home.server_pid().unwrap();
    assert_ne!(pid, dead_pid);
    assert!(alive(pid));
    assert_ne!(home.info().unwrap().token.as_deref(), Some("stale"));
    assert_eq!(code(&home.gmem(&["server", "status"])), 0);
}

#[test]
fn ping_defers_the_idle_exit_but_hello_does_not() {
    let home = Home::new();
    let envs = [("GRAPHMEM_SERVER_IDLE_SECS", "2")];
    assert_eq!(code(&home.gmem_with(&envs, &["server", "start"])), 0);
    let pid = home.server_pid().unwrap();
    let paths = home.paths();

    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(3500) {
        let mut client = server::connect(&paths, Some(Duration::from_secs(5)))
            .expect("a pinged server stays up past the idle limit");
        client.ping().unwrap();
        thread::sleep(Duration::from_millis(300));
    }

    wait_until("the server exits once only hello arrives", || {
        if let Ok(mut client) = server::connect(&paths, Some(Duration::from_secs(5))) {
            let _ = client.hello();
        }
        !paths.info.exists() && !paths.socket.exists() && !alive(pid)
    });
}

#[cfg(unix)]
#[test]
fn status_and_stop_need_no_data_directory_and_create_no_lock() {
    use std::os::unix::fs::PermissionsExt;

    let home = Home::new();
    // Nothing can be created under a read-only parent, so a lock file could not be either.
    let missing = home.dir.join("missing").join("home");
    fs::set_permissions(&home.dir, fs::Permissions::from_mode(0o500)).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_gmem"))
            .args(args)
            .env("GRAPHMEM_HOME", &missing)
            .output()
            .unwrap()
    };
    let status = run(&["server", "status"]);
    let stopped = run(&["server", "stop"]);
    fs::set_permissions(&home.dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(code(&status), 3, "{status:?}");
    assert_eq!(code(&stopped), 0, "{stopped:?}");
    assert_eq!(stdout(&stopped).trim(), "not running");
}

#[test]
fn status_and_stop_ignore_an_invalid_configuration() {
    let home = Home::new();
    assert_eq!(code(&home.gmem(&["server", "start"])), 0);
    fs::write(home.dir.join("config.toml"), "[embedding\nmodel = ").unwrap();
    assert_eq!(code(&home.gmem(&["server", "status"])), 0);
    assert_ne!(code(&home.gmem(&["server", "start"])), 0);
    let stopped = home.gmem(&["server", "stop"]);
    assert_eq!(code(&stopped), 0, "{stopped:?}");
    assert!(stdout(&stopped).starts_with("stopped: pid "));
    assert_eq!(code(&home.gmem(&["server", "status"])), 3);
}

#[test]
fn a_relative_data_directory_works_for_every_command() {
    let home = Home::new();
    let parent = home.dir.parent().unwrap().to_owned();
    let name = home.dir.file_name().unwrap().to_owned();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_gmem"))
            .args(args)
            .current_dir(&parent)
            .env("GRAPHMEM_HOME", &name)
            .output()
            .unwrap()
    };
    let started = run(&["server", "start"]);
    assert_eq!(code(&started), 0, "{started:?}");
    assert_eq!(code(&run(&["server", "status"])), 0);
    assert!(home.dir.join("server.json").exists());
    assert!(!home.dir.join(&name).exists(), "no nested data directory");
    assert_eq!(code(&run(&["server", "stop"])), 0);
}

#[test]
fn a_full_server_still_answers_control_requests_and_stops() {
    let home = Home::new();
    assert_eq!(code(&home.gmem(&["server", "start"])), 0);
    let paths = home.paths();
    let idle: Vec<_> = (0..16)
        .map(|_| server::connect(&paths, Some(Duration::from_secs(5))).unwrap())
        .collect();
    thread::sleep(Duration::from_millis(200));

    let mut client = server::connect(&paths, Some(Duration::from_secs(5))).unwrap();
    client.hello().unwrap();
    let busy = client.embed(TextKind::Query, &["x"]).unwrap_err();
    assert!(busy.to_string().contains("busy"), "{busy}");
    assert_eq!(code(&home.gmem(&["server", "status"])), 0);
    let stopped = home.gmem(&["server", "stop"]);
    assert_eq!(code(&stopped), 0, "{stopped:?}");
    drop(idle);
}

#[test]
fn stop_succeeds_while_a_request_is_in_flight() {
    let hub = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://127.0.0.1:{}", hub.local_addr().unwrap().port());
    let home = Home::new();
    let envs = [("HF_ENDPOINT", endpoint.as_str())];
    assert_eq!(code(&home.gmem_with(&envs, &["server", "start"])), 0);

    let paths = home.paths();
    let request = thread::spawn(move || {
        server::connect(&paths, None)
            .unwrap()
            .embed(TextKind::Query, &["x"])
    });
    // The model download connects to the hub and then waits for it forever.
    hub.set_nonblocking(true).unwrap();
    let held = Instant::now();
    let _held = loop {
        match hub.accept() {
            Ok((stream, _)) => break stream,
            Err(_) => {
                assert!(
                    held.elapsed() < Duration::from_secs(30),
                    "the server never asked the hub for the model"
                );
                thread::sleep(Duration::from_millis(20));
            }
        }
    };

    let stopped = home.gmem(&["server", "stop"]);
    assert_eq!(code(&stopped), 0, "{stopped:?}");
    assert!(stdout(&stopped).starts_with("stopped: pid "));
    assert!(request.join().unwrap().is_err());
}

#[test]
fn concurrent_starts_leave_one_server_and_one_started_report() {
    let home = Home::new();
    fs::create_dir_all(&home.dir).unwrap();
    // Hold the lock so every start is waiting when the first one gets it.
    let lock = FileLock::exclusive(&home.paths().lock, "test lock").unwrap();
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let (dir, exe) = (home.dir.clone(), env!("CARGO_BIN_EXE_gmem"));
            thread::spawn(move || {
                Command::new(exe)
                    .args(["server", "start"])
                    .env("GRAPHMEM_HOME", dir)
                    .output()
                    .unwrap()
            })
        })
        .collect();
    thread::sleep(Duration::from_millis(500));
    drop(lock);
    let outputs: Vec<_> = workers
        .into_iter()
        .map(|worker| worker.join().unwrap())
        .collect();
    for output in &outputs {
        assert_eq!(code(output), 0, "{output:?}");
    }
    let started = outputs
        .iter()
        .filter(|output| stdout(output).starts_with("started: "))
        .count();
    assert_eq!(started, 1, "{outputs:?}");
    let hello = server::connect(&home.paths(), Some(Duration::from_secs(5)))
        .unwrap()
        .hello()
        .unwrap();
    assert_eq!(Some(hello.pid), home.server_pid());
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
    let (answer, _) = raw_exchange(&home, &frame(r#"{"protocol":2,"op":"from_the_future"}"#));
    assert!(answer.contains("unsupported protocol 2"), "{answer}");

    let texts = vec!["x"; 257];
    let rejected = client.embed(TextKind::Document, &texts).unwrap_err();
    assert!(rejected.to_string().contains("at most 256"), "{rejected}");

    server::connect(&paths, Some(Duration::from_secs(5)))
        .unwrap()
        .ping()
        .unwrap();
}

#[test]
fn a_tcp_server_publishes_a_token_and_demands_it_in_hello() {
    let home = Home::new();
    let tcp = [("GRAPHMEM_SERVER_TRANSPORT", "tcp")];
    let started = home.gmem_with(&tcp, &["server", "start"]);
    assert_eq!(code(&started), 0, "{started:?}");

    let info = home.info().expect("server.json is written");
    assert_eq!(info.transport, Kind::Tcp);
    assert!(info.endpoint.starts_with("127.0.0.1:"), "{}", info.endpoint);
    let token = info.token.clone().expect("a tcp server publishes a token");
    assert_eq!(token.len(), 64);
    assert!(!home.paths().socket.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&home.paths().info)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let status = home.gmem(&["server", "status"]);
    assert_eq!(code(&status), 0, "{status:?}");
    assert!(stdout(&status).contains("transport: tcp"));
    assert!(!stdout(&status).contains(&token));

    let hello = |token: Option<&str>| {
        let body = token.map_or_else(
            || r#"{"protocol":1,"op":"hello"}"#.to_owned(),
            |token| format!(r#"{{"protocol":1,"op":"hello","token":"{token}"}}"#),
        );
        frame(&body)
    };
    for wrong in [None, Some("wrong"), Some(&token[..63])] {
        let (answer, closed) = raw_exchange(&home, &hello(wrong));
        assert!(answer.contains(r#""type":"error""#), "{answer}");
        assert!(!answer.contains(r#""pid""#), "{answer}");
        assert!(closed);
    }
    let (answer, closed) = raw_exchange(&home, &frame(r#"{"protocol":1,"op":"ping"}"#));
    assert!(answer.contains("authentication required"), "{answer}");
    assert!(closed);
    let (answer, closed) = raw_exchange(&home, &5000u32.to_be_bytes());
    assert!(answer.contains("exceeds"), "{answer}");
    assert!(closed);

    let paths = home.paths();
    let mut client = server::connect(&paths, Some(Duration::from_secs(5))).unwrap();
    assert_eq!(client.hello().unwrap().pid, info.pid);
    client.ping().unwrap();
    let stopped = home.gmem(&["server", "stop"]);
    assert_eq!(code(&stopped), 0, "{stopped:?}");
    assert!(!paths.info.exists());
}

#[test]
fn silent_unauthenticated_connections_cannot_starve_a_tcp_server() {
    let home = Home::new();
    let tcp = [("GRAPHMEM_SERVER_TRANSPORT", "tcp")];
    assert_eq!(code(&home.gmem_with(&tcp, &["server", "start"])), 0);
    let paths = home.paths();
    let silent: Vec<_> = (0..24)
        .filter_map(|_| server::connect(&paths, Some(Duration::from_secs(5))).ok())
        .collect();
    assert!(silent.len() >= 20);

    let started = Instant::now();
    let mut client = loop {
        let attempt = server::connect(&paths, Some(Duration::from_secs(5)))
            .map_err(|error| error.to_string())
            .and_then(|mut client| client.hello().map(|_| client).map_err(|e| e.to_string()));
        match attempt {
            Ok(client) => break client,
            Err(error) => {
                assert!(started.elapsed() < Duration::from_secs(4), "{error}");
                thread::sleep(Duration::from_millis(100));
            }
        }
    };
    client.shutdown().unwrap();
    drop(silent);
    wait_until("the server stops", || !paths.info.exists());
}

#[test]
fn a_damaged_server_json_never_deletes_a_live_servers_files() {
    let home = Home::new();
    let paths = home.paths();
    assert_eq!(code(&home.gmem(&["server", "start"])), 0);
    let original = fs::read(&paths.info).unwrap();
    let pid = home.server_pid().unwrap();

    // `stop` may still signal a pid it can verify, so it only runs without one.
    let damaged_files = [
        (
            format!(r#"{{"pid":{pid},"endpoint":5}}"#),
            vec!["status", "start"],
        ),
        ("{".to_owned(), vec!["status", "start", "stop"]),
    ];
    for (damaged, commands) in damaged_files {
        fs::write(&paths.info, &damaged).unwrap();
        for command in commands {
            let output = home.gmem(&["server", command]);
            assert_ne!(code(&output), 0, "{command}: {output:?}");
            assert_ne!(code(&output), 3, "{command}: {output:?}");
            assert!(
                stderr(&output).contains("unreadable"),
                "{}",
                stderr(&output)
            );
            assert_eq!(fs::read_to_string(&paths.info).unwrap(), damaged);
        }
    }
    fs::write(&paths.info, original).unwrap();
    assert_eq!(code(&home.gmem(&["server", "status"])), 0);

    let gone = Home::new();
    fs::write(
        &gone.paths().info,
        format!(r#"{{"pid":{},"endpoint":5}}"#, dead_pid()),
    )
    .unwrap();
    assert_eq!(code(&gone.gmem(&["server", "status"])), 3);
    assert!(!gone.paths().info.exists());
}

#[test]
fn a_token_refused_at_the_files_own_endpoint_marks_the_server_files_stale() {
    let home = Home::new();
    let paths = home.paths();
    let tcp = [("GRAPHMEM_SERVER_TRANSPORT", "tcp")];
    assert_eq!(code(&home.gmem_with(&tcp, &["server", "start"])), 0);
    let original = home.info().unwrap();

    let mut stale = original.clone();
    stale.pid = dead_pid();
    stale.token = Some("not the token".to_owned());
    stale.write(&paths).unwrap();
    assert_eq!(code(&home.gmem(&["server", "status"])), 3);
    assert!(!paths.info.exists());

    original.write(&paths).unwrap();
    let stopped = home.gmem(&["server", "stop"]);
    assert_eq!(code(&stopped), 0, "{stopped:?}");
    assert!(stdout(&stopped).starts_with("stopped: pid "));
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

/// Run with `--run-ignored all` and GRAPHMEM_EMBEDDING_CACHE_DIR pointing at a
/// cache that holds the configured model.
#[test]
#[ignore = "needs a cached model: set GRAPHMEM_EMBEDDING_CACHE_DIR"]
fn served_embeddings_match_the_in_process_embedder() {
    let cache_dir = std::env::var("GRAPHMEM_EMBEDDING_CACHE_DIR")
        .expect("GRAPHMEM_EMBEDDING_CACHE_DIR names a model cache");
    let home = Home::new();
    let mut config = embedding_config(&home.dir, &ConfigOverrides::default()).unwrap();
    config.backend = "cpu".to_owned();
    assert!(
        ModelCache::new(&config).has_files(&["config.json", "tokenizer.json", "model.safetensors"]),
        "the model is not cached in {cache_dir}"
    );
    let envs = [
        ("GRAPHMEM_EMBEDDING_BACKEND", "cpu"),
        ("GRAPHMEM_EMBEDDING_CACHE_DIR", cache_dir.as_str()),
    ];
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

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Environment of a CLI call that has embeddings on but no model and no hub.
fn unavailable_model(home: &Home) -> Vec<(String, String)> {
    let hub = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://127.0.0.1:{}", hub.local_addr().unwrap().port());
    drop(hub);
    vec![
        ("HF_ENDPOINT".to_owned(), endpoint),
        (
            "GRAPHMEM_EMBEDDING_CACHE_DIR".to_owned(),
            home.dir.join("models").display().to_string(),
        ),
    ]
}

fn search(home: &Home, envs: &[(String, String)]) -> Output {
    let envs: Vec<(&str, &str)> = envs
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    home.gmem_with(&envs, &["search", "retry"])
}

fn idle_secs(home: &Home) -> u64 {
    server::connect(&home.paths(), Some(Duration::from_secs(5)))
        .unwrap()
        .hello()
        .unwrap()
        .idle_secs
}

#[test]
fn a_server_with_another_model_is_reported_once_and_the_command_goes_local() {
    let home = Home::new();
    let served = [("GRAPHMEM_EMBEDDING_MODEL", "test/model-one")];
    assert_eq!(code(&home.gmem_with(&served, &["server", "start"])), 0);

    let mut envs = unavailable_model(&home);
    envs.push((
        "GRAPHMEM_EMBEDDING_MODEL".to_owned(),
        "test/model-two".to_owned(),
    ));
    let output = search(&home, &envs);

    assert_eq!(code(&output), 0, "{output:?}");
    let errors = stderr(&output);
    assert_eq!(errors.matches("test/model-one@main").count(), 1, "{errors}");
    assert!(errors.contains("test/model-two@main"), "{errors}");
    assert!(errors.contains("gmem server restart"), "{errors}");
    assert!(
        errors.contains("embedding unavailable; using lexical recall"),
        "{errors}"
    );
}

#[test]
fn a_server_that_cannot_embed_falls_back_to_the_local_path() {
    let home = Home::new();
    let envs = unavailable_model(&home);
    let served: Vec<(&str, &str)> = envs
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    assert_eq!(code(&home.gmem_with(&served, &["server", "start"])), 0);
    wait_until("the server has been idle for 2 s", || idle_secs(&home) >= 2);

    let output = search(&home, &envs);

    assert_eq!(code(&output), 0, "{output:?}");
    let errors = stderr(&output);
    assert!(errors.contains("embedding server not used"), "{errors}");
    assert!(
        errors.contains("embedding unavailable; using lexical recall"),
        "{errors}"
    );
    assert!(idle_secs(&home) < 2, "the server was not asked to embed");
}

#[test]
fn graphmem_server_off_never_contacts_the_server() {
    let home = Home::new();
    let mut envs = unavailable_model(&home);
    let served: Vec<(&str, &str)> = envs
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    assert_eq!(code(&home.gmem_with(&served, &["server", "start"])), 0);
    wait_until("the server has been idle for 2 s", || idle_secs(&home) >= 2);

    envs.push(("GRAPHMEM_SERVER".to_owned(), "off".to_owned()));
    let output = search(&home, &envs);

    assert_eq!(code(&output), 0, "{output:?}");
    let errors = stderr(&output);
    assert!(!errors.contains("embedding server"), "{errors}");
    assert!(
        errors.contains("embedding unavailable; using lexical recall"),
        "{errors}"
    );
    assert!(idle_secs(&home) >= 2, "the server was contacted");
}

/// Run with `--run-ignored only` and GRAPHMEM_EMBEDDING_CACHE_DIR pointing at
/// a cache that holds the configured model.
#[test]
#[ignore = "needs a cached model: set GRAPHMEM_EMBEDDING_CACHE_DIR"]
fn remember_and_search_give_the_same_answers_with_and_without_the_server() {
    let cache_dir = std::env::var("GRAPHMEM_EMBEDDING_CACHE_DIR")
        .expect("GRAPHMEM_EMBEDDING_CACHE_DIR names a model cache");
    let served = Home::new();
    let local = Home::new();
    let envs = [
        ("GRAPHMEM_EMBEDDING_BACKEND", "cpu"),
        ("GRAPHMEM_EMBEDDING_CACHE_DIR", cache_dir.as_str()),
    ];
    assert_eq!(code(&served.gmem_with(&envs, &["server", "start"])), 0);
    let off = [envs[0], envs[1], ("GRAPHMEM_SERVER", "off")];
    let long = "retry queue backoff ".repeat(200);
    let contents = [
        "the retry queue backs off exponentially",
        "tokens are cached per session",
        "a longer note about transport retries and timeouts in the client",
        long.as_str(),
    ];

    let mut stderrs = Vec::new();
    for (home, envs) in [(&served, &envs[..]), (&local, &off[..])] {
        for content in contents {
            let output = home.gmem_with(envs, &["remember", content]);
            assert_eq!(code(&output), 0, "{output:?}");
            stderrs.push(stderr(&output));
        }
    }
    let (with_server, without) = stderrs.split_at(contents.len());
    assert_eq!(with_server, without);
    assert!(with_server[3].contains("token limit"), "{with_server:?}");

    let ranked = |home: &Home, envs: &[(&str, &str)]| {
        let output = home.gmem_with(envs, &["--format", "json", "search", "retry backoff"]);
        assert_eq!(code(&output), 0, "{output:?}");
        assert_eq!(stderr(&output), "");
        let found: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
        found["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|result| (result["memory"]["id"].clone(), result["score"].clone()))
            .collect::<Vec<_>>()
    };
    let expected = ranked(&local, &off);
    assert_eq!(expected.len(), contents.len());
    assert_eq!(ranked(&served, &envs), expected);
    assert!(
        server::connect(&served.paths(), Some(Duration::from_secs(5)))
            .unwrap()
            .hello()
            .unwrap()
            .dimensions
            .is_some(),
        "the server never embedded anything"
    );
}

struct KillOnDrop(std::process::Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A server that answers `hello`. With `served` it answers every `embed` with
/// a vector per text and counts the requests; without, it never answers.
fn fake_server(
    home: &Home,
    backend: &str,
    served: Option<std::sync::Arc<AtomicUsize>>,
) -> std::sync::mpsc::Receiver<()> {
    use graphmem::infrastructure::server::{Hello, protocol};

    let config = embedding_config(&home.dir, &ConfigOverrides::default()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    ServerInfo::new(
        0,
        PROTOCOL_VERSION,
        Kind::Tcp,
        listener.local_addr().unwrap().to_string(),
        Some("fake".to_owned()),
    )
    .write(&home.paths())
    .unwrap();
    let (asked, embeds) = std::sync::mpsc::channel();
    let backend = backend.to_owned();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let (config, backend, asked) = (config.clone(), backend.clone(), asked.clone());
            let served = served.clone();
            thread::spawn(move || {
                let mut authenticated = false;
                while let Ok(Some(frame)) = protocol::read_frame(&mut stream) {
                    let request = protocol::parse_request(&frame).unwrap();
                    if let protocol::Request::Hello { token } = &request {
                        authenticated = token.as_deref() == Some("fake");
                    }
                    if !authenticated {
                        let message = "authentication required".to_owned();
                        let _ = protocol::write_frame(
                            &mut stream,
                            &protocol::Response::Error { message },
                        );
                        return;
                    }
                    match request {
                        protocol::Request::Embed { texts, .. } => {
                            let _ = asked.send(());
                            let Some(served) = &served else {
                                thread::sleep(Duration::from_secs(600));
                                return;
                            };
                            served.fetch_add(1, Ordering::SeqCst);
                            let vectors = texts
                                .iter()
                                .map(|text| vec![text.len() as f32, 1.0])
                                .collect();
                            protocol::write_frame(
                                &mut stream,
                                &protocol::Response::Embedded(server::Embedded {
                                    vectors,
                                    warnings: Vec::new(),
                                }),
                            )
                            .unwrap();
                        }
                        _ => protocol::write_frame(
                            &mut stream,
                            &protocol::Response::Hello(Hello {
                                protocol: PROTOCOL_VERSION,
                                version: env!("CARGO_PKG_VERSION").to_owned(),
                                pid: 0,
                                model: config.model.clone(),
                                revision: config.revision.clone(),
                                backend: backend.clone(),
                                dimensions: None,
                                token_limit: None,
                                uptime_secs: 0,
                                idle_secs: 0,
                            }),
                        )
                        .unwrap(),
                    }
                }
            });
        }
    });
    embeds
}

#[test]
fn a_stalled_server_never_blocks_other_writers() {
    let home = Home::new();
    let embeds = fake_server(&home, "cpu", None);
    let mut envs = unavailable_model(&home);
    envs.push(("GRAPHMEM_EMBEDDING_BACKEND".to_owned(), "cpu".to_owned()));
    let stalled = KillOnDrop(
        Command::new(env!("CARGO_BIN_EXE_gmem"))
            .args(["remember", "waits for the server"])
            .env("GRAPHMEM_HOME", &home.dir)
            .envs(envs.iter().map(|(name, value)| (name, value)))
            .spawn()
            .expect("gmem runs"),
    );
    embeds
        .recv_timeout(Duration::from_secs(15))
        .expect("the remember asked the server to embed");

    let other = home.gmem_with(
        &[("GRAPHMEM_EMBEDDINGS", "off")],
        &["remember", "unrelated"],
    );

    drop(stalled);
    assert_eq!(code(&other), 0, "{other:?}");
}

#[test]
fn start_refuses_a_server_with_another_backend() {
    let home = Home::new();
    let auto = [("GRAPHMEM_EMBEDDING_BACKEND", "auto")];
    assert_eq!(code(&home.gmem_with(&auto, &["server", "start"])), 0);

    let cpu = [("GRAPHMEM_EMBEDDING_BACKEND", "cpu")];
    let refused = home.gmem_with(&cpu, &["server", "start"]);

    assert_eq!(code(&refused), 1, "{refused:?}");
    let errors = stderr(&refused);
    assert!(errors.contains("auto backend"), "{errors}");
    assert!(errors.contains("gmem server restart"), "{errors}");
    assert_eq!(code(&home.gmem_with(&auto, &["server", "start"])), 0);
}

#[test]
fn remember_and_search_use_a_compatible_server_end_to_end() {
    let home = Home::new();
    let served = std::sync::Arc::new(AtomicUsize::new(0));
    let _embeds = fake_server(&home, "cpu", Some(served.clone()));
    let mut envs = unavailable_model(&home);
    envs.push(("GRAPHMEM_EMBEDDING_BACKEND".to_owned(), "cpu".to_owned()));
    let envs: Vec<(&str, &str)> = envs
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();

    let remembered = home.gmem_with(&envs, &["remember", "retry the upload queue"]);
    assert_eq!(code(&remembered), 0, "{remembered:?}");
    assert_eq!(stderr(&remembered), "");
    let found = home.gmem_with(&envs, &["--format", "json", "search", "retry queue"]);

    // The local model is unavailable, so results can only come from the server.
    assert_eq!(code(&found), 0, "{found:?}");
    assert_eq!(stderr(&found), "");
    let found: serde_json::Value = serde_json::from_str(&stdout(&found)).unwrap();
    let results = found["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{found}");
    assert_eq!(results[0]["memory"]["content"], "retry the upload queue");
    assert!(
        served.load(Ordering::SeqCst) >= 2,
        "remember and search both embed"
    );
}
