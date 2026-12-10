//! Local model-file cache in the Hugging Face hub layout, filled over HTTP.
//!
//! ```text
//! <cache_dir>/models--<owner>--<name>/
//!   refs/<revision>                  commit a branch or tag last resolved to
//!   blobs/<etag>                     file contents
//!   snapshots/<commit>/<file>        relative symlink to ../../blobs/<etag>
//! ```
//!
//! Lookups are cache-first: a file already in its snapshot is returned without
//! touching the network, even when the revision is a branch.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use thiserror::Error;
use ureq::http::{HeaderMap, Uri};
use ureq::tls::TlsConfig;

use crate::infrastructure::config::{EmbeddingConfig, HubConfig};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
// ureq bounds the whole body transfer rather than idle time, so this is a
// generous ceiling for the largest checkpoints, not a stall detector.
const BODY_TIMEOUT: Duration = Duration::from_secs(60 * 60);
const MAX_REDIRECTS: usize = 10;

#[derive(Debug, Error)]
pub enum ModelCacheError {
    #[error("model cache access failed: {0}")]
    Io(#[from] io::Error),
    #[error("{0} is not cached; run a search with embeddings enabled once to download the model")]
    NotCached(String),
    #[error("downloading {url} failed: {reason}")]
    Download { url: String, reason: String },
    #[error("downloading {url} failed with HTTP status {status}")]
    Status { url: String, status: u16 },
}

pub struct ModelCache {
    repo_dir: PathBuf,
    model: String,
    revision: String,
    hub: HubConfig,
}

impl ModelCache {
    pub fn new(config: &EmbeddingConfig) -> Self {
        Self {
            repo_dir: config
                .cache_dir
                .join(format!("models--{}", config.model.replace('/', "--"))),
            model: config.model.clone(),
            revision: config.revision.clone(),
            hub: config.hub.clone(),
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

    fn resolved_commit(&self) -> Option<String> {
        if is_commit_hash(&self.revision) {
            return Some(self.revision.clone());
        }
        let commit = fs::read_to_string(self.repo_dir.join("refs").join(&self.revision)).ok()?;
        let commit = commit.trim();
        is_safe_name(commit).then(|| commit.to_owned())
    }

    fn snapshot_path(&self, commit: &str, filename: &str) -> PathBuf {
        self.repo_dir.join("snapshots").join(commit).join(filename)
    }

    fn download(&self, filename: &str) -> Result<PathBuf, ModelCacheError> {
        let response = self.fetch(filename)?;
        let commit = if is_commit_hash(&self.revision) {
            self.revision.clone()
        } else {
            response.commit
        };
        let blobs = self.repo_dir.join("blobs");
        fs::create_dir_all(&blobs)?;
        let lock = File::create(blobs.join(format!("{}.lock", response.etag)))?;
        lock.lock()?;
        let blob = blobs.join(&response.etag);
        // Another process may have finished this blob while we waited for the lock.
        if !blob.is_file() {
            write_blob(&blob, response.body, &response.url)?;
        }
        if !is_commit_hash(&self.revision) {
            let reference = self.repo_dir.join("refs").join(&self.revision);
            create_parent(&reference)?;
            fs::write(reference, &commit)?;
        }
        let snapshot = self.snapshot_path(&commit, filename);
        link_snapshot(&snapshot, &blob, filename)?;
        Ok(snapshot)
    }

    fn fetch(&self, filename: &str) -> Result<Fetched, ModelCacheError> {
        // The ring provider has no post-quantum key exchange; downloads of public files do not need one.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let tls = TlsConfig::builder()
            .unversioned_rustls_crypto_provider(Arc::new(provider))
            .build();
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_recv_response(Some(RESPONSE_TIMEOUT))
            .timeout_recv_body(Some(BODY_TIMEOUT))
            .http_status_as_error(false)
            .max_redirects(0)
            .build()
            .into();
        let origin = format!(
            "{}/{}/resolve/{}/{filename}",
            self.hub.endpoint.trim_end_matches('/'),
            self.model,
            self.revision.replace('/', "%2F"),
        );
        let mut url = origin.clone();
        let mut commit = None;
        let mut linked_etag = None;
        for _ in 0..=MAX_REDIRECTS {
            let mut request = agent.get(&url);
            // Redirects go to CDNs on other hosts, which must not see the token.
            if let Some(token) = self
                .hub
                .token
                .as_ref()
                .filter(|_| same_origin(&origin, &url))
            {
                request = request.header("Authorization", format!("Bearer {token}"));
            }
            let response = request.call().map_err(|error| ModelCacheError::Download {
                url: url.clone(),
                reason: error.to_string(),
            })?;
            let status = response.status().as_u16();
            let headers = response.headers();
            commit = commit.or_else(|| header(headers, "x-repo-commit"));
            linked_etag = linked_etag.or_else(|| header(headers, "x-linked-etag"));
            if (300..400).contains(&status) {
                let location = header(headers, "location").ok_or_else(|| {
                    download_error(&url, "redirect without a Location header".to_owned())
                })?;
                url = resolve_location(&url, &location).ok_or_else(|| {
                    download_error(&url, format!("invalid redirect target {location:?}"))
                })?;
                continue;
            }
            if !(200..300).contains(&status) {
                return Err(ModelCacheError::Status { url, status });
            }
            let etag = linked_etag
                .or_else(|| header(headers, "etag"))
                .map(|etag| normalize_etag(&etag))
                .filter(|etag| is_safe_name(etag))
                .ok_or_else(|| download_error(&url, "missing or invalid ETag".to_owned()))?;
            let commit = commit
                .filter(|commit| is_safe_name(commit))
                .or_else(|| is_commit_hash(&self.revision).then(|| self.revision.clone()))
                .ok_or_else(|| {
                    download_error(&url, "missing or invalid X-Repo-Commit".to_owned())
                })?;
            return Ok(Fetched {
                url,
                commit,
                etag,
                body: response.into_body(),
            });
        }
        Err(download_error(&origin, "too many redirects".to_owned()))
    }
}

struct Fetched {
    url: String,
    commit: String,
    etag: String,
    body: ureq::Body,
}

fn download_error(url: &str, reason: String) -> ModelCacheError {
    ModelCacheError::Download {
        url: url.to_owned(),
        reason,
    }
}

fn write_blob(blob: &Path, body: ureq::Body, url: &str) -> Result<(), ModelCacheError> {
    let mut incomplete = blob.as_os_str().to_owned();
    incomplete.push(".incomplete");
    let incomplete = PathBuf::from(incomplete);
    let mut file = File::create(&incomplete)?;
    let written = io::copy(&mut body.into_reader(), &mut file).and_then(|_| file.sync_all());
    if let Err(error) = written {
        drop(file);
        let _ = fs::remove_file(&incomplete);
        return Err(download_error(url, error.to_string()));
    }
    fs::rename(&incomplete, blob)?;
    Ok(())
}

fn link_snapshot(snapshot: &Path, blob: &Path, filename: &str) -> Result<(), ModelCacheError> {
    create_parent(snapshot)?;
    if snapshot.symlink_metadata().is_ok() {
        fs::remove_file(snapshot)?;
    }
    #[cfg(unix)]
    {
        let depth = 2 + filename.matches('/').count();
        let target = Path::new(&"../".repeat(depth)).join("blobs").join(
            blob.file_name()
                .expect("blob path always ends in the etag file name"),
        );
        if let Err(error) = std::os::unix::fs::symlink(target, snapshot)
            && error.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(error.into());
        }
    }
    #[cfg(not(unix))]
    {
        let _ = filename;
        fs::copy(blob, snapshot)?;
    }
    Ok(())
}

fn create_parent(path: &Path) -> io::Result<()> {
    path.parent().map_or(Ok(()), fs::create_dir_all)
}

fn is_commit_hash(value: &str) -> bool {
    value.len() == 40 && value.chars().all(|c| c.is_ascii_hexdigit())
}

fn is_safe_name(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('.')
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

fn resolve_location(base: &str, location: &str) -> Option<String> {
    if location.starts_with("http://") || location.starts_with("https://") {
        return Some(location.to_owned());
    }
    let base_uri = base.parse::<Uri>().ok()?;
    let scheme = base_uri.scheme_str()?;
    let authority = base_uri.authority()?;
    if let Some(rest) = location.strip_prefix("//") {
        return Some(format!("{scheme}://{rest}"));
    }
    if location.starts_with('/') {
        return Some(format!("{scheme}://{authority}{location}"));
    }
    let path = base_uri.path();
    let directory = &path[..=path.rfind('/')?];
    Some(format!("{scheme}://{authority}{directory}{location}"))
}
