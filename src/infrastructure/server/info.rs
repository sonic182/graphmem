//! `server.json`: where a running server can be reached. It is written once
//! the server listens and removed when it exits; liveness is only proven by a
//! successful `hello`.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    time::{SystemTime, UNIX_EPOCH},
};

use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

use super::{ServerError, ServerPaths, transport::Kind};

const TOKEN_BYTES: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    pub pid: u32,
    pub protocol: u32,
    /// The gmem version of the server.
    pub version: String,
    pub transport: Kind,
    /// The socket path for `unix`, `127.0.0.1:<port>` for `tcp`.
    pub endpoint: String,
    /// Shared secret a TCP client sends in `hello`; absent for `unix`, where
    /// file permissions protect the socket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// Seconds since the Unix epoch.
    pub started_at: u64,
}

impl ServerInfo {
    pub fn new(
        pid: u32,
        protocol: u32,
        transport: Kind,
        endpoint: String,
        token: Option<String>,
    ) -> Self {
        Self {
            pid,
            protocol,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            transport,
            endpoint,
            token,
            started_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs()),
        }
    }

    /// `NotFound` when there is no file, `InvalidData` when it cannot be parsed.
    pub fn read(paths: &ServerPaths) -> io::Result<Self> {
        let bytes = fs::read(&paths.info)?;
        serde_json::from_slice(&bytes).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is unreadable: {error}", paths.info.display()),
            )
        })
    }

    /// The pid of a file that does not parse as a whole, so that a server
    /// whose `server.json` is damaged is not mistaken for a dead one.
    pub fn read_pid(paths: &ServerPaths) -> Option<u32> {
        let value: serde_json::Value = serde_json::from_slice(&fs::read(&paths.info).ok()?).ok()?;
        u32::try_from(value.get("pid")?.as_u64()?).ok()
    }

    /// Writes a temporary file (owner-only on Unix) and renames it into place,
    /// so a reader never sees a partial file.
    pub fn write(&self, paths: &ServerPaths) -> io::Result<()> {
        let temporary = paths.info.with_extension("json.tmp");
        let result = self
            .write_to(&temporary)
            .and_then(|()| fs::rename(&temporary, &paths.info));
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }

    fn write_to(&self, path: &std::path::Path) -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.create(true).write(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(path)?;
        let json = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        file.write_all(&json)?;
        file.write_all(b"\n")?;
        file.sync_all()
    }
}

/// 32 bytes from the operating system's generator, as 64 hex characters.
pub fn new_token() -> Result<String, ServerError> {
    let mut bytes = [0u8; TOKEN_BYTES];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| ServerError::Failed("the system random generator failed".to_owned()))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_is_read_back_and_tokens_are_random() {
        let dir = std::env::temp_dir().join(format!("gi{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let paths = ServerPaths::new(&dir);

        for (transport, endpoint, token) in [
            (
                Kind::Tcp,
                "127.0.0.1:4567".to_owned(),
                Some(new_token().unwrap()),
            ),
            (Kind::Unix, "/tmp/server.sock".to_owned(), None),
        ] {
            let info = ServerInfo::new(7, 1, transport, endpoint, token);
            info.write(&paths).unwrap();
            assert_eq!(ServerInfo::read(&paths).unwrap(), info);
        }
        assert!(!paths.info.with_extension("json.tmp").exists());
        assert!(!fs::read_to_string(&paths.info).unwrap().contains("token"));

        let (first, second) = (new_token().unwrap(), new_token().unwrap());
        assert_eq!(first.len(), TOKEN_BYTES * 2);
        assert_ne!(first, second);
        fs::write(&paths.info, "{").unwrap();
        assert_eq!(
            ServerInfo::read(&paths).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
