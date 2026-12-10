//! Starting, stopping and inspecting the server process. `server.json` is only
//! trusted after the server it names has answered `hello`.

use std::{
    fs::{self, OpenOptions},
    io,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use crate::infrastructure::{config::EmbeddingConfig, file_lock::FileLock};

use super::{
    Hello, PROTOCOL_VERSION, ServerError, ServerInfo, ServerPaths, connect,
    daemon::{install_signal_handlers, serve},
    info::new_token,
    process,
    protocol::{AUTH_REQUIRED, INVALID_TOKEN},
    transport::{Kind, Listener},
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
    /// Nothing listens at the endpoint (no `server.json`, or it refuses).
    NotRunning,
    /// Something accepted and then hung up or refused the token; `server.json`
    /// must confirm its pid is dead.
    Dropped,
}

/// Asks the endpoint for `hello`. A missing, refusing or resetting endpoint
/// means no server; one that accepts but does not answer in time is an error. Callers
/// that delete files probe again under the lock first.
fn probe(paths: &ServerPaths) -> Result<Probe, ServerError> {
    if let Err(error) = ServerInfo::read(paths)
        && error.kind() == io::ErrorKind::InvalidData
    {
        return unreadable(paths, error);
    }
    match connect(paths, Some(PROBE_TIMEOUT)).and_then(|mut client| client.hello()) {
        Ok(hello) => Ok(Probe::Running(hello)),
        Err(error) if error.server_is_gone() => Ok(if error.endpoint_is_dead() {
            Probe::NotRunning
        } else {
            Probe::Dropped
        }),
        // The file's own endpoint does not accept the file's token: another
        // process holds the port, or the file is stale.
        Err(ServerError::Remote(message))
            if message == AUTH_REQUIRED || message == INVALID_TOKEN =>
        {
            Ok(Probe::Dropped)
        }
        Err(error) => Err(error),
    }
}

/// A `server.json` that does not parse is only stale when the pid in it, if
/// any can be read, is not a live gmem server; otherwise nothing is deleted.
fn unreadable(paths: &ServerPaths, error: io::Error) -> Result<Probe, ServerError> {
    match ServerInfo::read_pid(paths) {
        Some(pid)
            if pid > 1 && (!process::alive(pid) || process::is_gmem_server(pid) == Some(false)) =>
        {
            Ok(Probe::NotRunning)
        }
        _ => Err(ServerError::Failed(format!(
            "{error}; if no gmem server is running, remove the file"
        ))),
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
    remove_if_present(&paths.info)
}

/// Removes the files of a server that is not running. After a hang-up rather
/// than a refusal, `server.json` must first show that no gmem server is alive.
fn clear_stale(paths: &ServerPaths, probe: &Probe) -> Result<(), ServerError> {
    if matches!(probe, Probe::Dropped)
        && let Some(pid) = read_pid(paths).filter(|&pid| process::alive(pid))
        && process::is_gmem_server(pid) != Some(false)
    {
        return Err(ServerError::Failed(format!(
            "the server (pid {pid}) did not accept the connection but is still alive; \
             not removing its files"
        )));
    }
    Ok(remove_leftovers(paths)?)
}

fn restrict_data_dir(paths: &ServerPaths) -> io::Result<()> {
    fs::create_dir_all(&paths.dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&paths.dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// The running server, or `None`; leftovers of a dead one are removed. A data
/// directory without a socket or `server.json` is never touched.
pub fn status(paths: &ServerPaths) -> Result<Option<Hello>, ServerError> {
    if let Probe::Running(hello) = probe(paths)? {
        return Ok(Some(hello));
    }
    if !paths.socket.exists() && !paths.info.exists() {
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
    check_transport(paths)?;
    restrict_data_dir(paths)?;
    let lock = FileLock::exclusive(&paths.lock, LOCK_NOTICE)?;
    match probe(paths)? {
        Probe::Running(hello) => {
            return match super::mismatch(&hello, config) {
                None => Ok(StartOutcome::AlreadyRunning(hello)),
                Some(reason) => Err(ServerError::Failed(format!(
                    "the running server cannot serve this configuration: {reason}; \
                     run `gmem server restart`"
                ))),
            };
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

/// Fails early for a transport the platform cannot serve or a socket path
/// that cannot be bound.
fn check_transport(paths: &ServerPaths) -> Result<Kind, ServerError> {
    let kind = Kind::selected()?;
    if kind == Kind::Unix {
        paths.check_socket_path()?;
    }
    Ok(kind)
}

fn spawn(paths: &ServerPaths, extra_args: &[String]) -> Result<Child, ServerError> {
    let mut log = OpenOptions::new();
    log.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut log, 0o600);
    let log = log.open(&paths.log)?;
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(extra_args)
        .args(["server", "run"])
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    detach(&mut command);
    Ok(command.spawn()?)
}

/// A new process group keeps the terminal's Ctrl-C and job control away from
/// the server.
#[cfg(unix)]
fn detach(command: &mut Command) {
    std::os::unix::process::CommandExt::process_group(command, 0);
}

/// The child must not inherit this process's own stdin, stdout and stderr:
/// Windows hands a child every inheritable handle, and a pipe a caller captured
/// our output with would then stay open until the server exits. The child's
/// own stdio is passed explicitly and stays inheritable.
#[cfg(windows)]
fn stop_inheriting_stdio() {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(id: u32) -> *mut c_void;
        fn SetHandleInformation(handle: *mut c_void, mask: u32, flags: u32) -> i32;
    }
    const HANDLE_FLAG_INHERIT: u32 = 1;
    const STD_HANDLES: [i32; 3] = [-10, -11, -12];
    for id in STD_HANDLES {
        // SAFETY: both calls take plain values; an invalid handle only fails.
        unsafe {
            let handle = GetStdHandle(id as u32);
            if !handle.is_null() && handle as isize != -1 {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

/// No console of its own (so no window, and closing the parent's console does
/// not end it) and no Ctrl-C from the parent's.
#[cfg(windows)]
fn detach(command: &mut Command) {
    stop_inheriting_stdio();
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    std::os::windows::process::CommandExt::creation_flags(
        command,
        DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP,
    );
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
/// to SIGTERM when it does not (on Windows it reports the pid instead).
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

/// The server holds its endpoint but does not answer: signal the process named
/// in `server.json`, but only if it is alive and verifiably a `gmem server run`.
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
        // Errors are expected while the server is shutting down.
        if matches!(probe(paths), Ok(Probe::NotRunning)) && !paths.info.exists() {
            return true;
        }
        thread::sleep(POLL);
    }
    false
}

fn read_pid(paths: &ServerPaths) -> Option<u32> {
    ServerInfo::read_pid(paths)
}

/// Signals only the pid `server.json` names. A process that is already gone is
/// the outcome we wanted.
fn terminate(paths: &ServerPaths, pid: u32) -> Result<(), ServerError> {
    if pid <= 1 || read_pid(paths) != Some(pid) {
        return Err(ServerError::Failed(format!(
            "refusing to signal pid {pid}: it is not the pid in {}",
            paths.info.display()
        )));
    }
    process::terminate(pid)
        .map_err(|error| ServerError::Failed(format!("could not signal pid {pid}: {error}")))
}

/// Removes `server.json` and the socket on exit, but only when they are still ours.
struct Registration<'a> {
    paths: &'a ServerPaths,
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        let _lock = FileLock::exclusive(&self.paths.lock, LOCK_NOTICE);
        if read_pid(self.paths) == Some(std::process::id()) {
            let _ = remove_leftovers(self.paths);
        }
    }
}

/// Serves in the foreground until stopped. Fails when a server already runs.
pub fn run(paths: &ServerPaths, config: EmbeddingConfig) -> Result<(), ServerError> {
    let kind = check_transport(paths)?;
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
    let token = (kind == Kind::Tcp).then(new_token).transpose()?;
    let (listener, endpoint) = Listener::bind(kind, paths)?;
    let info = ServerInfo::new(
        std::process::id(),
        PROTOCOL_VERSION,
        kind,
        endpoint.clone(),
        token.clone(),
    );
    if let Err(error) = info.write(paths) {
        let _ = remove_leftovers(paths);
        return Err(error.into());
    }
    drop(lock);
    let registration = Registration { paths };
    tracing::info!(%kind, %endpoint, model = %config.model, "embedding server listening");
    let result = serve(listener, config, token);
    drop(registration);
    result
}
