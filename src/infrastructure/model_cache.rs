//! Local model-file cache in the Hugging Face hub layout, filled over HTTP.
//!
//! ```text
//! <cache_dir>/models--<owner>--<name>/
//!   refs/<revision>                  commit a branch or tag last resolved to
//!   blobs/<etag>                     file contents
//!   snapshots/<commit>/<file>        relative symlink to ../../blobs/<etag>
//! <cache_dir>/.locks/models--<owner>--<name>/<etag>.lock
//! ```
//!
//! Lookups are cache-first: a file already in its snapshot is returned without
//! touching the network, even when the revision is a branch.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use thiserror::Error;
use ureq::http::{HeaderMap, Uri};
use ureq::tls::{RootCerts, TlsConfig};

use crate::infrastructure::config::{EmbeddingConfig, HubConfig};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(10);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
// ureq bounds the whole body transfer rather than idle time, so the ceiling
// grows with the file size: a base plus the time the file takes at this rate.
const BODY_BASE_TIMEOUT: Duration = Duration::from_secs(60);
const BODY_MIN_BYTES_PER_SECOND: u64 = 64 * 1024;
const BODY_UNKNOWN_SIZE: u64 = 256 * 1024 * 1024;
const BODY_MAX_TIMEOUT: Duration = Duration::from_secs(4 * 60 * 60);
const MAX_REDIRECTS: usize = 10;

#[derive(Debug, Error)]
pub enum ModelCacheError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("{0} is not cached; run a search with embeddings enabled once to download the model")]
    NotCached(String),
    #[error("downloading {url} failed: {reason}")]
    Download { url: String, reason: String },
    #[error("downloading {url} failed with HTTP status {status}")]
    Status { url: String, status: u16 },
}

pub struct ModelCache {
    cache_dir: PathBuf,
    repo_folder: String,
    model: String,
    revision: String,
    hub: HubConfig,
    agent: OnceLock<ureq::Agent>,
}

impl ModelCache {
    pub fn new(config: &EmbeddingConfig) -> Self {
        Self {
            cache_dir: config.cache_dir.clone(),
            repo_folder: format!("models--{}", config.model.replace('/', "--")),
            model: config.model.clone(),
            revision: config.revision.clone(),
            hub: config.hub.clone(),
            agent: OnceLock::new(),
        }
    }

    /// Returns the cached file without ever touching the network.
    pub fn cached_file(&self, filename: &str) -> Result<PathBuf, ModelCacheError> {
        let path = self
            .resolved_commit()
            .map(|commit| self.snapshot_path(&commit, filename))
            .filter(|path| path.is_file());
        path.ok_or_else(|| ModelCacheError::NotCached(filename.to_owned()))
    }

    pub fn has_files(&self, filenames: &[&str]) -> bool {
        filenames
            .iter()
            .all(|filename| self.cached_file(filename).is_ok())
    }

    /// Returns the cached file, downloading it first when it is missing.
    pub fn file(&self, filename: &str) -> Result<PathBuf, ModelCacheError> {
        match self.cached_file(filename) {
            Err(ModelCacheError::NotCached(_)) => self.download(filename),
            result => result,
        }
    }

    fn repo_dir(&self) -> PathBuf {
        self.cache_dir.join(&self.repo_folder)
    }

    fn resolved_commit(&self) -> Option<String> {
        if is_commit_hash(&self.revision) {
            return Some(self.revision.clone());
        }
        let commit = fs::read_to_string(self.repo_dir().join("refs").join(&self.revision)).ok()?;
        let commit = commit.trim();
        is_safe_name(commit).then(|| commit.to_owned())
    }

    fn snapshot_path(&self, commit: &str, filename: &str) -> PathBuf {
        self.repo_dir()
            .join("snapshots")
            .join(commit)
            .join(filename)
    }

    fn download(&self, filename: &str) -> Result<PathBuf, ModelCacheError> {
        // Errors name this URL only: redirect targets are signed and short-lived.
        let origin = format!(
            "{}/{}/resolve/{}/{filename}",
            self.hub.endpoint.trim_end_matches('/'),
            self.model,
            self.revision.replace('/', "%2F"),
        );
        let mut fetched = self.fetch(&origin)?;
        let (_lock, waited) = self.lock_blob(&fetched.etag, filename)?;
        let mut blob = self.repo_dir().join("blobs").join(&fetched.etag);
        if waited && !blob.is_file() {
            // The response sat idle while another process held the lock; start over.
            fetched = self.fetch(&origin)?;
            blob = self.repo_dir().join("blobs").join(&fetched.etag);
        }
        let commit = if is_commit_hash(&self.revision) {
            self.revision.clone()
        } else {
            fetched.commit
        };
        // Another process may have finished this blob while we waited for the lock.
        if !blob.is_file() {
            create_parent(&blob)?;
            write_blob(&blob, fetched.body, fetched.expected_len, &origin)?;
        }
        if !is_commit_hash(&self.revision) {
            let reference = self.repo_dir().join("refs").join(&self.revision);
            create_parent(&reference)?;
            write_atomically(&reference, commit.as_bytes())?;
        }
        let snapshot = self.snapshot_path(&commit, filename);
        link_snapshot(&snapshot, &blob, filename)?;
        Ok(snapshot)
    }

    fn lock_blob(&self, etag: &str, filename: &str) -> Result<(File, bool), ModelCacheError> {
        let path = self
            .cache_dir
            .join(".locks")
            .join(&self.repo_folder)
            .join(format!("{etag}.lock"));
        create_parent(&path)?;
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        let waited = match lock.try_lock() {
            Ok(()) => false,
            Err(TryLockError::WouldBlock) => {
                tracing::info!("waiting for another gmem process to finish downloading {filename}");
                lock.lock()?;
                true
            }
            Err(TryLockError::Error(error)) => return Err(error.into()),
        };
        Ok((lock, waited))
    }

    fn agent(&self) -> &ureq::Agent {
        self.agent.get_or_init(|| {
            // The ring provider has no post-quantum key exchange; downloads of public files do not need one.
            #[allow(deprecated)]
            let provider = rustls::crypto::ring::default_provider();
            let tls = TlsConfig::builder()
                .root_certs(RootCerts::PlatformVerifier)
                .unversioned_rustls_crypto_provider(Arc::new(provider))
                .build();
            ureq::Agent::config_builder()
                .tls_config(tls)
                .timeout_resolve(Some(RESOLVE_TIMEOUT))
                .timeout_connect(Some(CONNECT_TIMEOUT))
                .timeout_recv_response(Some(RESPONSE_TIMEOUT))
                .http_status_as_error(false)
                .max_redirects(0)
                .build()
                .into()
        })
    }

    fn fetch(&self, origin: &str) -> Result<Fetched, ModelCacheError> {
        let mut url = origin.to_owned();
        let mut commit = None;
        let mut linked_etag = None;
        let mut linked_size = None;
        for _ in 0..=MAX_REDIRECTS {
            // Redirects go to CDNs on other hosts: they must not see the token,
            // and their headers are not trusted for the commit, etag or size.
            let on_origin = same_origin(origin, &url);
            let mut request = self
                .agent()
                .get(&url)
                .config()
                .timeout_recv_body(Some(body_timeout(linked_size)))
                .build();
            if let Some(token) = self.hub.token.as_ref().filter(|_| on_origin) {
                request = request.header("Authorization", format!("Bearer {token}"));
            }
            let response = request
                .call()
                .map_err(|error| download_error(origin, error.to_string()))?;
            let status = response.status().as_u16();
            let headers = response.headers();
            if on_origin {
                commit = commit.or_else(|| header(headers, "x-repo-commit"));
                linked_etag = linked_etag.or_else(|| header(headers, "x-linked-etag"));
                linked_size = linked_size
                    .or_else(|| header(headers, "x-linked-size")?.trim().parse::<u64>().ok());
            }
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let location = header(headers, "location").ok_or_else(|| {
                    download_error(origin, "redirect without a Location header".to_owned())
                })?;
                url = redirect_target(&url, &location).map_err(|reason| {
                    download_error(origin, format!("refused redirect: {reason}"))
                })?;
                continue;
            }
            if !(200..300).contains(&status) {
                return Err(ModelCacheError::Status {
                    url: origin.to_owned(),
                    status,
                });
            }
            let etag = linked_etag
                .or_else(|| header(headers, "etag"))
                .map(|etag| normalize_etag(&etag))
                .filter(|etag| is_safe_name(etag))
                .ok_or_else(|| download_error(origin, "missing or invalid ETag".to_owned()))?;
            let commit = commit
                .filter(|commit| is_safe_name(commit))
                .or_else(|| is_commit_hash(&self.revision).then(|| self.revision.clone()))
                .ok_or_else(|| {
                    download_error(origin, "missing or invalid X-Repo-Commit".to_owned())
                })?;
            let chunked = header(headers, "transfer-encoding")
                .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"));
            let expected_len = linked_size.or_else(|| response.body().content_length());
            if expected_len.is_none() && !chunked {
                return Err(download_error(
                    origin,
                    "response does not state its length, so truncation cannot be detected"
                        .to_owned(),
                ));
            }
            return Ok(Fetched {
                commit,
                etag,
                expected_len,
                body: response.into_body(),
            });
        }
        Err(download_error(origin, "too many redirects".to_owned()))
    }
}

struct Fetched {
    commit: String,
    etag: String,
    expected_len: Option<u64>,
    body: ureq::Body,
}

fn body_timeout(size: Option<u64>) -> Duration {
    let transfer = size.unwrap_or(BODY_UNKNOWN_SIZE) / BODY_MIN_BYTES_PER_SECOND;
    (BODY_BASE_TIMEOUT + Duration::from_secs(transfer)).min(BODY_MAX_TIMEOUT)
}

fn download_error(url: &str, reason: String) -> ModelCacheError {
    ModelCacheError::Download {
        url: url.to_owned(),
        reason,
    }
}

fn write_blob(
    blob: &Path,
    body: ureq::Body,
    expected_len: Option<u64>,
    origin: &str,
) -> Result<(), ModelCacheError> {
    let mut incomplete = blob.as_os_str().to_owned();
    incomplete.push(".incomplete");
    let incomplete = PathBuf::from(incomplete);
    if let Err(reason) = copy_body(&incomplete, body, expected_len) {
        let _ = fs::remove_file(&incomplete);
        return Err(download_error(origin, reason));
    }
    if let Err(error) = fs::rename(&incomplete, blob) {
        let _ = fs::remove_file(&incomplete);
        return Err(error.into());
    }
    Ok(())
}

fn copy_body(path: &Path, body: ureq::Body, expected_len: Option<u64>) -> Result<(), String> {
    let mut file = File::create(path).map_err(|error| error.to_string())?;
    let written =
        io::copy(&mut body.into_reader(), &mut file).map_err(|error| error.to_string())?;
    if let Some(expected) = expected_len.filter(|expected| *expected != written) {
        return Err(format!("received {written} bytes, expected {expected}"));
    }
    file.sync_all().map_err(|error| error.to_string())
}

/// Replaces `path` in one rename so readers never see a missing or partial entry.
fn write_atomically(path: &Path, contents: &[u8]) -> io::Result<()> {
    let temporary = temporary_sibling(path);
    fs::write(&temporary, contents)?;
    fs::rename(&temporary, path).inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })
}

fn link_snapshot(snapshot: &Path, blob: &Path, filename: &str) -> Result<(), ModelCacheError> {
    create_parent(snapshot)?;
    let temporary = temporary_sibling(snapshot);
    let _ = fs::remove_file(&temporary);
    #[cfg(unix)]
    {
        let depth = 2 + filename.matches('/').count();
        let target = Path::new(&"../".repeat(depth)).join("blobs").join(
            blob.file_name()
                .expect("blob path always ends in the etag file name"),
        );
        std::os::unix::fs::symlink(target, &temporary)?;
    }
    #[cfg(not(unix))]
    {
        let _ = filename;
        fs::copy(blob, &temporary)?;
    }
    fs::rename(&temporary, snapshot).map_err(|error| {
        let _ = fs::remove_file(&temporary);
        error.into()
    })
}

fn temporary_sibling(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(format!(".tmp{}", std::process::id()));
    path.with_file_name(name)
}

fn create_parent(path: &Path) -> io::Result<()> {
    path.parent().map_or(Ok(()), fs::create_dir_all)
}

fn is_commit_hash(value: &str) -> bool {
    value.len() == 40 && value.chars().all(|c| c.is_ascii_hexdigit())
}

/// Server-provided names become file names; the suffixes are the ones this
/// module uses for its own files in the same directory.
fn is_safe_name(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('.')
        && !value.ends_with(".lock")
        && !value.ends_with(".incomplete")
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn normalize_etag(etag: &str) -> String {
    let etag = etag.trim();
    let etag = etag.strip_prefix("W/").unwrap_or(etag);
    etag.trim_matches('"').to_owned()
}

fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers.get(name)?.to_str().ok().map(str::to_owned)
}

fn same_origin(left: &str, right: &str) -> bool {
    match (left.parse::<Uri>(), right.parse::<Uri>()) {
        (Ok(left), Ok(right)) => {
            left.scheme() == right.scheme() && left.authority() == right.authority()
        }
        _ => false,
    }
}

struct Url<'a> {
    scheme: String,
    authority: &'a str,
    path: &'a str,
    query: &'a str,
}

fn split_url(url: &str) -> Option<Url<'_>> {
    let (scheme, rest) = url.split_once("://")?;
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, rest) = rest.split_at(end);
    let (path, query) = rest.split_at(rest.find('?').unwrap_or(rest.len()));
    Some(Url {
        scheme: scheme.to_ascii_lowercase(),
        authority,
        path: if path.is_empty() { "/" } else { path },
        query,
    })
}

fn has_scheme(location: &str) -> bool {
    let Some((scheme, _)) = location.split_once(':') else {
        return false;
    };
    scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn remove_dot_segments(path: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "." => {}
            ".." => {
                if kept.len() > 1 {
                    kept.pop();
                }
            }
            other => kept.push(other),
        }
    }
    kept.join("/")
}

/// Resolves a `Location` header against the URL that returned it (RFC 3986,
/// without fragments) and refuses anything that is not http(s) or that lowers
/// https to http.
fn redirect_target(base: &str, location: &str) -> Result<String, String> {
    let location = location.split('#').next().unwrap_or_default().trim();
    let base = split_url(base).ok_or("invalid base URL")?;
    let absolute = if has_scheme(location) {
        location.to_owned()
    } else if location.starts_with("//") {
        format!("{}:{location}", base.scheme)
    } else {
        let (relative_path, relative_query) =
            location.split_at(location.find('?').unwrap_or(location.len()));
        let path = if relative_path.is_empty() {
            base.path.to_owned()
        } else if relative_path.starts_with('/') {
            relative_path.to_owned()
        } else {
            let directory = &base.path[..=base.path.rfind('/').unwrap_or(0)];
            format!("{directory}{relative_path}")
        };
        let query = if location.is_empty() {
            base.query
        } else {
            relative_query
        };
        format!("{}://{}{path}{query}", base.scheme, base.authority)
    };
    let target = split_url(&absolute).ok_or_else(|| format!("unsupported target {location:?}"))?;
    if target.scheme != "http" && target.scheme != "https" {
        return Err(format!("unsupported scheme {:?}", target.scheme));
    }
    if base.scheme == "https" && target.scheme == "http" {
        return Err("https to http downgrade".to_owned());
    }
    Ok(format!(
        "{}://{}{}{}",
        target.scheme,
        target.authority,
        remove_dot_segments(target.path),
        target.query
    ))
}

#[cfg(test)]
mod tests {
    use super::redirect_target;

    #[test]
    fn redirects_resolve_like_rfc_3986_and_never_downgrade() {
        let base = "https://hub.test/a/b/file.json?x=1";
        for (location, expected) in [
            ("https://cdn.test/blob?sig=1", "https://cdn.test/blob?sig=1"),
            ("HTTPS://cdn.test/blob", "https://cdn.test/blob"),
            ("//cdn.test/blob", "https://cdn.test/blob"),
            ("/api/blob?v=2", "https://hub.test/api/blob?v=2"),
            ("?sig=1", "https://hub.test/a/b/file.json?sig=1"),
            ("other.json", "https://hub.test/a/b/other.json"),
            ("../c/./d.json#frag", "https://hub.test/a/c/d.json"),
        ] {
            assert_eq!(
                redirect_target(base, location).unwrap(),
                expected,
                "{location}"
            );
        }
        for location in [
            "http://cdn.test/blob",
            "HTTP://cdn.test/blob",
            "//cdn.test/blob".replace("//", "http://").as_str(),
            "ftp://cdn.test/blob",
            "file:///etc/passwd",
        ] {
            assert!(redirect_target(base, location).is_err(), "{location}");
        }
        assert!(redirect_target("http://127.0.0.1:1/x", "http://other.test/y").is_ok());
    }
}
