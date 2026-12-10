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
    process,
    transport::Listener,
};

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const START_TIMEOUT: Duration = Duration::from_secs(10);
// Longer than the server's drain, so a stop during a request still succeeds.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);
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
    /// Nothing listens on the socket (missing or refusing).
    NotRunning,
    /// Something accepted and then hung up; the pid file must confirm it is dead.
    Dropped,
}

/// Asks the socket for `hello`. A missing, refusing or resetting socket means
/// no server; one that accepts but does not answer in time is an error. Callers
/// that delete files probe again under the lock first.
fn probe(paths: &ServerPaths) -> Result<Probe, ServerError> {
    match connect(paths, Some(PROBE_TIMEOUT)).and_then(|mut client| client.hello()) {
        Ok(hello) => Ok(Probe::Running(hello)),
        Err(error) if error.server_is_gone() => Ok(if error.socket_is_dead() {
            Probe::NotRunning
        } else {
            Probe::Dropped
        }),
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

/// Removes the files of a server that is not running. After a hang-up rather
/// than a refusal, the pid file must first show that no gmem server is alive.
fn clear_stale(paths: &ServerPaths, probe: &Probe) -> Result<(), ServerError> {
    if matches!(probe, Probe::Dropped)
        && let Some(pid) = read_pid(paths).filter(|&pid| process::alive(pid))
        && process::is_gmem_server(pid) != Some(false)
    {
        return Err(ServerError::Failed(format!(
            "the server (pid {pid}) closed the connection but is still alive; \
             not removing its files"
        )));
    }
    Ok(remove_leftovers(paths)?)
}

fn restrict_data_dir(paths: &ServerPaths) -> io::Result<()> {
    fs::create_dir_all(&paths.dir)?;
    fs::set_permissions(&paths.dir, fs::Permissions::from_mode(0o700))
}

/// The running server, or `None`; leftovers of a dead one are removed. A data
/// directory without a socket or pid file is never touched.
pub fn status(paths: &ServerPaths) -> Result<Option<Hello>, ServerError> {
    if let Probe::Running(hello) = probe(paths)? {
        return Ok(Some(hello));
    }
    if !paths.socket.exists() && !paths.pid.exists() {
        return Ok(None);
    }
    let _lock = FileLock::exclusive(&paths.lock, LOCK_NOTICE)?;
    match probe(paths)? {
        Probe::Running(hello) => Ok(Some(hello)),
        other => {
            clear_stale(paths, &other)?;
            Ok(None)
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
    paths.check_socket_path()?;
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
        other => clear_stale(paths, &other)?,
    }
    let mut child = spawn(paths, extra_args)?;
    drop(lock);
    let hello = wait_until_ready(paths, &mut child)?;
    // A concurrent start may have won; then the server is not our child.
    Ok(if hello.pid == child.id() {
        StartOutcome::Started(hello)
    } else {
        StartOutcome::AlreadyRunning(hello)
    })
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
    let hello = match status(paths) {
        Ok(Some(hello)) => hello,
        Ok(None) => return Ok(StopOutcome::NotRunning),
        Err(error) => return stop_unresponsive(paths, error),
    };
    let asked = connect(paths, Some(PROBE_TIMEOUT)).and_then(|mut client| client.shutdown());
    match asked {
        Err(error) if !error.server_is_gone() && !matches!(error, ServerError::Remote(_)) => {
            return Err(error);
        }
        _ => {}
    }
    if !wait_until_gone(paths, STOP_TIMEOUT) {
        if status(paths)?.is_none() {
            return Ok(StopOutcome::Stopped { pid: hello.pid });
        }
        terminate(paths, hello.pid)?;
        if !wait_until_gone(paths, STOP_TIMEOUT) {
            return Err(ServerError::Failed(format!(
                "the server (pid {}) did not stop",
                hello.pid
            )));
        }
    }
    Ok(StopOutcome::Stopped { pid: hello.pid })
}

/// The server holds its socket but does not answer: signal the process named
/// in the pid file, but only if it is alive and verifiably a `gmem server run`.
fn stop_unresponsive(paths: &ServerPaths, cause: ServerError) -> Result<StopOutcome, ServerError> {
    let Some(pid) = read_pid(paths).filter(|&pid| pid > 1 && process::alive(pid)) else {
        return Err(cause);
    };
    match process::is_gmem_server(pid) {
        Some(true) => {}
        Some(false) => return Err(cause),
        None => {
            return Err(ServerError::Failed(format!(
                "{cause}; not signalling pid {pid} because it cannot be verified as a gmem server"
            )));
        }
    }
    terminate(paths, pid)?;
    if !wait_until_gone(paths, STOP_TIMEOUT) {
        return Err(ServerError::Failed(format!(
            "the server (pid {pid}) did not stop"
        )));
    }
    Ok(StopOutcome::Stopped { pid })
}

fn wait_until_gone(paths: &ServerPaths, timeout: Duration) -> bool {
    let started = Instant::now();
    while started.elapsed() < timeout {
        // Errors are expected while the server closes its socket.
        if matches!(probe(paths), Ok(Probe::NotRunning)) && !paths.pid.exists() {
            return true;
        }
        thread::sleep(POLL);
    }
    false
}

fn read_pid(paths: &ServerPaths) -> Option<u32> {
    fs::read_to_string(&paths.pid).ok()?.trim().parse().ok()
}

/// Signals only the pid the pid file names. A process that is already gone is
/// the outcome we wanted.
fn terminate(paths: &ServerPaths, pid: u32) -> Result<(), ServerError> {
    if pid <= 1 || read_pid(paths) != Some(pid) {
        return Err(ServerError::Failed(format!(
            "refusing to signal pid {pid}: it is not the pid in {}",
            paths.pid.display()
        )));
    }
    process::terminate(pid)
        .map_err(|error| ServerError::Failed(format!("could not signal pid {pid}: {error}")))
}

/// Removes the pid file and socket on exit, but only when they are still ours.
struct Registration<'a> {
    paths: &'a ServerPaths,
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        let _lock = FileLock::exclusive(&self.paths.lock, LOCK_NOTICE);
        let ours = fs::read_to_string(&self.paths.pid)
            .is_ok_and(|pid| pid.trim() == std::process::id().to_string());
        if ours {
            let _ = remove_leftovers(self.paths);
        }
    }
}

fn write_pid_file(paths: &ServerPaths) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(&paths.pid)?;
    writeln!(file, "{}", std::process::id())
}

/// Serves in the foreground until stopped. Fails when a server already runs.
pub fn run(paths: &ServerPaths, config: EmbeddingConfig) -> Result<(), ServerError> {
    paths.check_socket_path()?;
    restrict_data_dir(paths)?;
    install_signal_handlers();
    let lock = FileLock::exclusive(&paths.lock, LOCK_NOTICE)?;
    if let Probe::Running(hello) = probe(paths)? {
        return Err(ServerError::Failed(format!(
            "a server is already running (pid {})",
            hello.pid
        )));
    }
    clear_stale(paths, &Probe::NotRunning)?;
    let listener = Listener::bind(&paths.socket)?;
    if let Err(error) = write_pid_file(paths) {
        let _ = remove_leftovers(paths);
        return Err(error.into());
    }
    drop(lock);
    let registration = Registration { paths };
    tracing::info!(socket = %paths.socket.display(), model = %config.model, "embedding server listening");
    let result = serve(listener, config);
    drop(registration);
    result
}
