//! Looking at and signalling another process by pid.

use std::{ffi::c_int, io, path::Path};

unsafe extern "C" {
    fn kill(pid: c_int, signal: c_int) -> c_int;
}

const SIGTERM: c_int = 15;
const ESRCH: i32 = 3;

fn send(pid: u32, signal: c_int) -> io::Result<()> {
    let pid = c_int::try_from(pid).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: kill takes plain integers and has no memory preconditions.
    if unsafe { kill(pid, signal) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// A process we may not signal (EPERM) still exists.
pub fn alive(pid: u32) -> bool {
    match send(pid, 0) {
        Ok(()) => true,
        Err(error) => error.raw_os_error() != Some(ESRCH),
    }
}

/// Asks the process to terminate; one that is already gone counts as done.
pub fn terminate(pid: u32) -> io::Result<()> {
    match send(pid, SIGTERM) {
        Err(error) if error.raw_os_error() == Some(ESRCH) => Ok(()),
        result => result,
    }
}

/// Whether `pid` runs `gmem server run`; `None` when that cannot be told.
pub fn is_gmem_server(pid: u32) -> Option<bool> {
    let arguments = command_line(pid)?;
    let program = Path::new(arguments.first()?).file_name()?.to_str()?;
    let has = |word: &str| arguments.iter().any(|argument| argument == word);
    Some(program == "gmem" && has("server") && has("run"))
}

#[cfg(target_os = "linux")]
fn command_line(pid: u32) -> Option<Vec<String>> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let arguments: Vec<String> = raw
        .split(|&byte| byte == 0)
        .filter(|argument| !argument.is_empty())
        .map(|argument| String::from_utf8_lossy(argument).into_owned())
        .collect();
    Some(arguments).filter(|arguments| !arguments.is_empty())
}

#[cfg(not(target_os = "linux"))]
fn command_line(pid: u32) -> Option<Vec<String>> {
    use std::process::{Command, Stdio};

    let output = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "command="])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let line = String::from_utf8(output.stdout).ok()?;
    let arguments: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
    Some(arguments).filter(|arguments| !arguments.is_empty())
}
