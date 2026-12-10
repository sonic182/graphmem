//! Starting, stopping and inspecting the server process. The pid file is only
//! trusted after the server behind the socket has answered `hello`.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::{
        fs::{OpenOptionsExt, PermissionsExt},
        process::CommandExt,
    },
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use crate::infrastructure::{config::EmbeddingConfig, file_lock::FileLock};

use super::{
    Hello, ServerError, ServerPaths, connect,
    daemon::{install_signal_handlers, serve},
    transport::Listener,
};

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const START_TIMEOUT: Duration = Duration::from_secs(10);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(50);
const LOCK_NOTICE: &str = "waiting for another gmem server command";

#[derive(Debug)]
pub enum StartOutcome {
    Started(Hello),
    AlreadyRunning(Hello),
}

#[derive(Debug)]
pub enum StopOutcome {
    Stopped { pid: u32 },
    NotRunning,
}

enum Probe {
    Running(Hello),
    NotRunning,
}

/// Asks the socket for `hello`. A missing or refusing socket means no server;
/// a server that accepts but does not answer is an error, never "stale".
fn probe(paths: &ServerPaths) -> Result<Probe, ServerError> {
    match connect(paths, Some(PROBE_TIMEOUT)) {
        Ok(mut client) => client.hello().map(Probe::Running),
        Err(ServerError::Io(error))
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            Ok(Probe::NotRunning)
        }
        Err(error) => Err(error),
    }
}

fn remove_if_present(path: &std::path::Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn remove_leftovers(paths: &ServerPaths) -> io::Result<()> {
    remove_if_present(&paths.socket)?;
    remove_if_present(&paths.pid)
}

fn restrict_data_dir(paths: &ServerPaths) -> io::Result<()> {
    fs::create_dir_all(&paths.dir)?;
    fs::set_permissions(&paths.dir, fs::Permissions::from_mode(0o700))
}

/// The running server, or `None`; leftovers of a dead one are removed.
pub fn status(paths: &ServerPaths) -> Result<Option<Hello>, ServerError> {
    match probe(paths)? {
        Probe::Running(hello) => Ok(Some(hello)),
        Probe::NotRunning => {
            let _lock = FileLock::exclusive(&paths.lock, LOCK_NOTICE)?;
            match probe(paths)? {
                Probe::Running(hello) => Ok(Some(hello)),
                Probe::NotRunning => {
                    remove_leftovers(paths)?;
                    Ok(None)
                }
            }
        }
    }
}

/// Runs `gmem server run` detached and waits until it answers `hello`.
/// `extra_args` are global `gmem` flags handed on to the child.
pub fn start(
    paths: &ServerPaths,
    config: &EmbeddingConfig,
    extra_args: &[String],
) -> Result<StartOutcome, ServerError> {
    restrict_data_dir(paths)?;
    let lock = FileLock::exclusive(&paths.lock, LOCK_NOTICE)?;
    match probe(paths)? {
        Probe::Running(hello)
            if hello.model == config.model && hello.revision == config.revision =>
        {
            return Ok(StartOutcome::AlreadyRunning(hello));
        }
        Probe::Running(hello) => {
            return Err(ServerError::Failed(format!(
                "the server runs {} (revision {}) but {} (revision {}) is configured; \
                 run `gmem server restart`",
                hello.model, hello.revision, config.model, config.revision
            )));
        }
        Probe::NotRunning => remove_leftovers(paths)?,
    }
    let mut child = spawn(paths, extra_args)?;
    drop(lock);
    wait_until_ready(paths, &mut child).map(StartOutcome::Started)
}

fn spawn(paths: &ServerPaths, extra_args: &[String]) -> Result<Child, ServerError> {
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&paths.log)?;
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(extra_args)
        .args(["server", "run"])
        .current_dir(&paths.dir)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        // A new process group keeps the terminal's Ctrl-C and job control away from it.
        .process_group(0);
    Ok(command.spawn()?)
}

fn wait_until_ready(paths: &ServerPaths, child: &mut Child) -> Result<Hello, ServerError> {
    let started = Instant::now();
    loop {
        if let Probe::Running(hello) = probe(paths)? {
            return Ok(hello);
        }
        if let Some(exit) = child.try_wait()? {
            return Err(ServerError::Failed(format!(
                "the server exited with {exit}; see {}",
                paths.log.display()
            )));
        }
        if started.elapsed() >= START_TIMEOUT {
            return Err(ServerError::Failed(format!(
                "the server did not answer within {} seconds; see {}",
                START_TIMEOUT.as_secs(),
                paths.log.display()
            )));
        }
        thread::sleep(POLL);
    }
}

/// Asks the server to shut down and waits until its files are gone; falls back
/// to SIGTERM when it does not.
pub fn stop(paths: &ServerPaths) -> Result<StopOutcome, ServerError> {
    let Some(hello) = status(paths)? else {
        return Ok(StopOutcome::NotRunning);
    };
    connect(paths, Some(PROBE_TIMEOUT))?.shutdown()?;
    if !wait_until_gone(paths, STOP_TIMEOUT)? {
        terminate(hello.pid)?;
        if !wait_until_gone(paths, STOP_TIMEOUT)? {
            return Err(ServerError::Failed(format!(
                "the server (pid {}) did not stop",
                hello.pid
            )));
        }
    }
    Ok(StopOutcome::Stopped { pid: hello.pid })
}

fn wait_until_gone(paths: &ServerPaths, timeout: Duration) -> Result<bool, ServerError> {
    let started = Instant::now();
    while started.elapsed() < timeout {
        // Errors are expected while the server closes its socket.
        if matches!(probe(paths), Ok(Probe::NotRunning)) && !paths.pid.exists() {
            return Ok(true);
        }
        thread::sleep(POLL);
    }
    Ok(false)
}

fn terminate(pid: u32) -> Result<(), ServerError> {
    let status = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(ServerError::Failed(format!("could not signal pid {pid}")))
    }
}

/// Removes the pid file and socket on exit, but only when they are still ours.
struct Registration<'a> {
    paths: &'a ServerPaths,
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        let ours = fs::read_to_string(&self.paths.pid)
            .is_ok_and(|pid| pid.trim() == std::process::id().to_string());
        if ours {
            let _ = remove_leftovers(self.paths);
        }
    }
}

/// Serves in the foreground until stopped. Fails when a server already runs.
pub fn run(paths: &ServerPaths, config: EmbeddingConfig) -> Result<(), ServerError> {
    restrict_data_dir(paths)?;
    install_signal_handlers();
    let lock = FileLock::exclusive(&paths.lock, LOCK_NOTICE)?;
    if let Probe::Running(hello) = probe(paths)? {
        return Err(ServerError::Failed(format!(
            "a server is already running (pid {})",
            hello.pid
        )));
    }
    remove_leftovers(paths)?;
    let listener = Listener::bind(&paths.socket)?;
    let registration = Registration { paths };
    let mut pid_file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(&paths.pid)?;
    writeln!(pid_file, "{}", std::process::id())?;
    drop((pid_file, lock));
    tracing::info!(socket = %paths.socket.display(), model = %config.model, "embedding server listening");
    let result = serve(listener, config);
    drop(registration);
    result
}
