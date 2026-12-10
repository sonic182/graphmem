use std::{
    env, fs,
    path::{Path, PathBuf},
};

use serde::Deserialize;
use thiserror::Error;

const DEFAULT_MODEL: &str = "sentence-transformers/msmarco-MiniLM-L6-cos-v5";
const DEFAULT_REVISION: &str = "main";
const DEFAULT_HUB_ENDPOINT: &str = "https://huggingface.co";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddingConfig {
    pub enabled: bool,
    pub model: String,
    pub revision: String,
    pub cache_dir: PathBuf,
    pub backend: String,
    /// Texts per model call; `None` lets the embedder pick one for its device.
    pub batch_size: Option<usize>,
    pub hub: HubConfig,
}

/// Where model files are downloaded from (`HF_ENDPOINT`, `HF_TOKEN`).
#[derive(Clone, PartialEq, Eq)]
pub struct HubConfig {
    pub endpoint: String,
    pub token: Option<String>,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            endpoint: DEFAULT_HUB_ENDPOINT.to_owned(),
            token: None,
        }
    }
}

impl std::fmt::Debug for HubConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HubConfig")
            .field("endpoint", &self.endpoint)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RetrievalConfig {
    pub seed_top_k: usize,
    pub seed_temperature: f64,
    pub memory_seed_weight: f64,
    pub entity_anchor_weight: f64,
    pub damping: f64,
}

impl Default for RetrievalConfig {
    fn default() -> Self {
        Self {
            seed_top_k: 20,
            seed_temperature: 0.05,
            memory_seed_weight: 0.5,
            entity_anchor_weight: 0.2,
            damping: 0.5,
        }
    }
}

/// Per-field command-line overrides. `None` means "not passed", so the file
/// or built-in default still applies. Resolution order is env > CLI > file >
/// default.
#[derive(Debug, Clone, Copy, Default)]
pub struct RetrievalOverrides {
    pub seed_top_k: Option<usize>,
    pub seed_temperature: Option<f64>,
    pub memory_seed_weight: Option<f64>,
    pub entity_anchor_weight: Option<f64>,
    pub damping: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ConfigOverrides {
    pub embedding_batch_size: Option<usize>,
    pub retrieval: RetrievalOverrides,
}

#[cfg(feature = "code")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeConfig {
    pub enabled: bool,
    pub max_files: usize,
    pub index_threads: Option<usize>,
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("configuration error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid configuration: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("invalid configuration: {0}")]
    Invalid(String),
}

#[derive(Debug, Default, Deserialize)]
struct FileConfig {
    embedding: Option<FileEmbeddingConfig>,
    retrieval: Option<FileRetrievalConfig>,
    #[cfg(feature = "code")]
    code: Option<toml::Value>,
}

#[cfg(feature = "code")]
#[derive(Debug, Default, Deserialize)]
struct FileCodeConfig {
    enabled: Option<bool>,
    max_files: Option<usize>,
    index_threads: Option<FileThreads>,
}

#[cfg(feature = "code")]
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum FileThreads {
    Count(usize),
    Name(String),
}

#[derive(Debug, Default, Deserialize)]
struct FileEmbeddingConfig {
    enabled: Option<bool>,
    model: Option<String>,
    revision: Option<String>,
    cache_dir: Option<PathBuf>,
    backend: Option<String>,
    batch_size: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
struct FileRetrievalConfig {
    seed_top_k: Option<usize>,
    seed_temperature: Option<f64>,
    memory_seed_weight: Option<f64>,
    entity_anchor_weight: Option<f64>,
    damping: Option<f64>,
}

fn read_file_config(data_dir: &Path) -> Result<FileConfig, ConfigError> {
    match fs::read_to_string(data_dir.join("config.toml")) {
        Ok(contents) => Ok(toml::from_str::<FileConfig>(&contents)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(FileConfig::default()),
        Err(error) => Err(error.into()),
    }
}

pub fn embedding_config(
    data_dir: &Path,
    overrides: &ConfigOverrides,
) -> Result<EmbeddingConfig, ConfigError> {
    let embedding = read_file_config(data_dir)?.embedding.unwrap_or_default();
    let batch_size = env_number("GRAPHMEM_EMBEDDING_BATCH_SIZE")?
        .or(overrides.embedding_batch_size)
        .or(embedding.batch_size);
    if let Some(batch_size) = batch_size {
        validate_batch_size(batch_size)?;
    }
    let config = EmbeddingConfig {
        enabled: env::var("GRAPHMEM_EMBEDDINGS")
            .ok()
            .map(|value| value != "off")
            .or(embedding.enabled)
            .unwrap_or(true),
        model: env_value("GRAPHMEM_EMBEDDING_MODEL")
            .or(embedding.model)
            .unwrap_or_else(|| DEFAULT_MODEL.to_owned()),
        revision: env_value("GRAPHMEM_EMBEDDING_REVISION")
            .or(embedding.revision)
            .unwrap_or_else(|| DEFAULT_REVISION.to_owned()),
        cache_dir: env::var_os("GRAPHMEM_EMBEDDING_CACHE_DIR")
            .map(PathBuf::from)
            .or(embedding.cache_dir)
            .unwrap_or_else(|| data_dir.join("models")),
        backend: env_value("GRAPHMEM_EMBEDDING_BACKEND")
            .or(embedding.backend)
            .unwrap_or_else(|| "auto".to_owned()),
        batch_size,
        hub: hub_config(&|name| env_value(name)),
    };
    if config.enabled {
        validate_hub_path("model", &config.model)?;
        validate_hub_path("revision", &config.revision)?;
    }
    Ok(config)
}

fn hub_config(env: &dyn Fn(&str) -> Option<String>) -> HubConfig {
    HubConfig {
        endpoint: env("HF_ENDPOINT").unwrap_or_else(|| DEFAULT_HUB_ENDPOINT.to_owned()),
        token: hub_token(env),
    }
}

/// Same sources and order as `hf-hub`: `HF_TOKEN`, the file at `HF_TOKEN_PATH`,
/// then `<HF_HOME>/token`; `HF_HUB_DISABLE_IMPLICIT_TOKEN` turns all of them off.
fn hub_token(env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let disabled = env("HF_HUB_DISABLE_IMPLICIT_TOKEN").is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    });
    if disabled {
        return None;
    }
    let read = |path: PathBuf| {
        let token = fs::read_to_string(path).ok()?;
        Some(token.trim().to_owned()).filter(|token| !token.is_empty())
    };
    env("HF_TOKEN")
        .or_else(|| env("HF_TOKEN_PATH").and_then(|path| read(PathBuf::from(path))))
        .or_else(|| read(hf_home(env)?.join("token")))
}

fn hf_home(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    env("HF_HOME").map(PathBuf::from).or_else(|| {
        let cache = match env("XDG_CACHE_HOME") {
            Some(xdg) => PathBuf::from(xdg),
            None => directories::BaseDirs::new()?.home_dir().join(".cache"),
        };
        Some(cache.join("huggingface"))
    })
}

/// A model id or revision becomes part of cache paths and request URLs, so it
/// must not climb out of the cache or reshape the URL.
fn validate_hub_path(field: &str, value: &str) -> Result<(), ConfigError> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+');
    let valid = value
        .split('/')
        .all(|part| !part.is_empty() && part != "." && part != ".." && part.chars().all(allowed));
    if valid {
        return Ok(());
    }
    Err(ConfigError::Invalid(format!(
        "embedding.{field} {value:?} may only contain letters, digits, '-', '_', '.', '+' and '/' separating non-empty names, without '.' or '..' components"
    )))
}

pub fn validate_batch_size(batch_size: usize) -> Result<(), ConfigError> {
    if batch_size == 0 {
        return Err(ConfigError::Invalid(
            "embedding.batch_size must be at least 1".to_owned(),
        ));
    }
    Ok(())
}

pub fn retrieval_config(
    data_dir: &Path,
    overrides: &ConfigOverrides,
) -> Result<RetrievalConfig, ConfigError> {
    let file = read_file_config(data_dir)?.retrieval.unwrap_or_default();
    let cli = &overrides.retrieval;
    let defaults = RetrievalConfig::default();
    let config = RetrievalConfig {
        seed_top_k: env_number("GRAPHMEM_RETRIEVAL_SEED_TOP_K")?
            .or(cli.seed_top_k)
            .or(file.seed_top_k)
            .unwrap_or(defaults.seed_top_k),
        seed_temperature: env_number("GRAPHMEM_RETRIEVAL_SEED_TEMPERATURE")?
            .or(cli.seed_temperature)
            .or(file.seed_temperature)
            .unwrap_or(defaults.seed_temperature),
        memory_seed_weight: env_number("GRAPHMEM_RETRIEVAL_MEMORY_SEED_WEIGHT")?
            .or(cli.memory_seed_weight)
            .or(file.memory_seed_weight)
            .unwrap_or(defaults.memory_seed_weight),
        entity_anchor_weight: env_number("GRAPHMEM_RETRIEVAL_ENTITY_ANCHOR_WEIGHT")?
            .or(cli.entity_anchor_weight)
            .or(file.entity_anchor_weight)
            .unwrap_or(defaults.entity_anchor_weight),
        damping: env_number("GRAPHMEM_RETRIEVAL_DAMPING")?
            .or(cli.damping)
            .or(file.damping)
            .unwrap_or(defaults.damping),
    };
    if config.seed_top_k == 0 {
        return Err(ConfigError::Invalid(
            "retrieval.seed_top_k must be at least 1".to_owned(),
        ));
    }
    if !(config.seed_temperature > 0.0 && config.seed_temperature <= 1.0) {
        return Err(ConfigError::Invalid(
            "retrieval.seed_temperature must be between 0 and 1".to_owned(),
        ));
    }
    if !(0.0..=1.0).contains(&config.memory_seed_weight) {
        return Err(ConfigError::Invalid(
            "retrieval.memory_seed_weight must be between 0 and 1".to_owned(),
        ));
    }
    if !(0.0..=1.0).contains(&config.entity_anchor_weight) {
        return Err(ConfigError::Invalid(
            "retrieval.entity_anchor_weight must be between 0 and 1".to_owned(),
        ));
    }
    if !(config.damping > 0.0 && config.damping < 1.0) {
        return Err(ConfigError::Invalid(
            "retrieval.damping must be between 0 and 1, exclusive".to_owned(),
        ));
    }
    Ok(config)
}

#[cfg(feature = "code")]
pub fn code_config(data_dir: &Path) -> Result<CodeConfig, ConfigError> {
    let file: FileCodeConfig = read_file_config(data_dir)?
        .code
        .map(toml::Value::try_into)
        .transpose()?
        .unwrap_or_default();
    let max_files = env_number("GRAPHMEM_CODE_MAX_FILES")?
        .or(file.max_files)
        .unwrap_or(20_000);
    if max_files == 0 {
        return Err(ConfigError::Invalid(
            "code.max_files must be at least 1".to_owned(),
        ));
    }
    let index_threads = match (env_value("GRAPHMEM_CODE_INDEX_THREADS"), file.index_threads) {
        (Some(value), _) | (None, Some(FileThreads::Name(value))) => index_threads(&value)?,
        (None, Some(FileThreads::Count(count))) => index_threads(&count.to_string())?,
        (None, None) => None,
    };
    Ok(CodeConfig {
        enabled: env::var("GRAPHMEM_CODE")
            .ok()
            .map(|value| value != "off")
            .or(file.enabled)
            .unwrap_or(true),
        max_files,
        index_threads,
    })
}

#[cfg(feature = "code")]
fn index_threads(value: &str) -> Result<Option<usize>, ConfigError> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    match value.parse::<usize>() {
        Ok(count) if count >= 1 => Ok(Some(count)),
        _ => Err(ConfigError::Invalid(
            "code.index_threads must be \"auto\" or a positive integer".to_owned(),
        )),
    }
}

fn env_value(name: &str) -> Option<String> {
    env::var(name).ok().filter(|value| !value.trim().is_empty())
}

fn env_number<T: std::str::FromStr>(name: &str) -> Result<Option<T>, ConfigError> {
    env_value(name)
        .map(|value| {
            value
                .trim()
                .parse::<T>()
                .map_err(|_| ConfigError::Invalid(format!("{name} must be a number")))
        })
        .transpose()
}

#[cfg(test)]
mod tests {
    use std::{env, fs};

    use super::{
        ConfigOverrides, DEFAULT_MODEL, RetrievalOverrides, embedding_config, hub_config,
        retrieval_config, validate_hub_path,
    };

    #[test]
    fn default_model_is_msmarco_minilm_l6_cos() {
        assert_eq!(
            DEFAULT_MODEL,
            "sentence-transformers/msmarco-MiniLM-L6-cos-v5"
        );
    }

    #[test]
    fn environment_overrides_file_configuration() {
        let root = env::temp_dir().join(format!("graphmem-config-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("config.toml"),
            "[embedding]\nmodel = 'file-model'\nrevision = 'file-revision'\nbackend = 'cpu'\n[runtime]\nworker_threads = 2\n",
        )
        .unwrap();
        unsafe { env::set_var("GRAPHMEM_EMBEDDING_MODEL", "environment-model") };
        let config = embedding_config(&root, &ConfigOverrides::default()).unwrap();
        unsafe { env::remove_var("GRAPHMEM_EMBEDDING_MODEL") };
        assert_eq!(config.model, "environment-model");
        assert_eq!(config.revision, "file-revision");
        assert_eq!(config.backend, "cpu");
        assert_eq!(config.batch_size, None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn hub_settings_follow_hf_hub_precedence() {
        let root = env::temp_dir().join(format!("graphmem-hub-config-{}", std::process::id()));
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let token_file = root.join("token-path");
        fs::write(home.join("token"), "from-home\n").unwrap();
        fs::write(&token_file, " from-path \n").unwrap();
        let home_dir = home.to_str().unwrap().to_owned();
        let path = token_file.to_str().unwrap().to_owned();
        let hub = |vars: &[(&str, &str)]| {
            let vars: Vec<_> = vars
                .iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect();
            hub_config(&|name| {
                vars.iter()
                    .find(|(candidate, _)| candidate == name)
                    .map(|(_, value)| value.clone())
            })
        };
        let home_only = [("HF_HOME", home_dir.as_str())];
        let with_path = [
            ("HF_HOME", home_dir.as_str()),
            ("HF_TOKEN_PATH", path.as_str()),
        ];
        assert_eq!(hub(&[]).endpoint, "https://huggingface.co");
        assert_eq!(
            hub(&[("HF_ENDPOINT", "http://mirror")]).endpoint,
            "http://mirror"
        );
        assert_eq!(hub(&home_only).token.as_deref(), Some("from-home"));
        assert_eq!(hub(&with_path).token.as_deref(), Some("from-path"));
        let with_env = [
            ("HF_HOME", home_dir.as_str()),
            ("HF_TOKEN_PATH", path.as_str()),
            ("HF_TOKEN", "from-env"),
        ];
        assert_eq!(hub(&with_env).token.as_deref(), Some("from-env"));
        let disabled = [
            ("HF_TOKEN", "from-env"),
            ("HF_HUB_DISABLE_IMPLICIT_TOKEN", "1"),
        ];
        assert_eq!(hub(&disabled).token, None);
        let not_disabled = [
            ("HF_TOKEN", "from-env"),
            ("HF_HUB_DISABLE_IMPLICIT_TOKEN", "0"),
        ];
        assert_eq!(hub(&not_disabled).token.as_deref(), Some("from-env"));
        let upper = [
            ("HF_TOKEN", "from-env"),
            ("HF_HUB_DISABLE_IMPLICIT_TOKEN", "TRUE"),
        ];
        assert_eq!(hub(&upper).token, None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn invalid_revision_is_rejected_only_when_embeddings_are_enabled() {
        let root = env::temp_dir().join(format!("graphmem-revision-config-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let config = |enabled: bool| {
            fs::write(
                root.join("config.toml"),
                format!("[embedding]\nenabled = {enabled}\nrevision = '../x'\n"),
            )
            .unwrap();
            embedding_config(&root, &ConfigOverrides::default())
        };
        assert!(config(false).is_ok());
        assert!(config(true).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn model_and_revision_cannot_escape_the_cache() {
        for valid in ["main", "refs/pr/1", "v1.0+cpu", "owner/name"] {
            assert!(validate_hub_path("revision", valid).is_ok(), "{valid}");
        }
        for invalid in [
            "", "..", "../x", "a/../b", "/abs", "a//b", "a\\b", "a?b", "a b", "a/.",
        ] {
            assert!(
                validate_hub_path("revision", invalid).is_err(),
                "{invalid:?}"
            );
        }
    }

    #[test]
    fn batch_size_prefers_environment_and_rejects_zero() {
        let root = env::temp_dir().join(format!("graphmem-batch-config-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("config.toml"), "[embedding]\nbatch_size = 8\n").unwrap();
        assert_eq!(
            embedding_config(&root, &ConfigOverrides::default())
                .unwrap()
                .batch_size,
            Some(8)
        );
        let cli = ConfigOverrides {
            embedding_batch_size: Some(16),
            ..ConfigOverrides::default()
        };
        assert_eq!(embedding_config(&root, &cli).unwrap().batch_size, Some(16));
        unsafe { env::set_var("GRAPHMEM_EMBEDDING_BATCH_SIZE", "32") };
        let from_environment = embedding_config(&root, &cli).map(|config| config.batch_size);
        unsafe { env::set_var("GRAPHMEM_EMBEDDING_BATCH_SIZE", "0") };
        let zero = embedding_config(&root, &ConfigOverrides::default());
        unsafe { env::remove_var("GRAPHMEM_EMBEDDING_BATCH_SIZE") };
        assert_eq!(from_environment.unwrap(), Some(32));
        assert!(zero.is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn retrieval_overrides_follow_environment_then_cli_then_file() {
        let root =
            env::temp_dir().join(format!("graphmem-retrieval-config-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("config.toml"),
            "[retrieval]\ndamping = 0.6\nmemory_seed_weight = 0.4\n",
        )
        .unwrap();
        let cli = ConfigOverrides {
            retrieval: RetrievalOverrides {
                damping: Some(0.7),
                seed_top_k: Some(5),
                ..RetrievalOverrides::default()
            },
            ..ConfigOverrides::default()
        };

        // CLI beats the file; a field only the CLI sets beats the default; a
        // field only the file sets survives a partial CLI override.
        let config = retrieval_config(&root, &cli).unwrap();
        assert_eq!(config.damping, 0.7);
        assert_eq!(config.seed_top_k, 5);
        assert_eq!(config.memory_seed_weight, 0.4);
        assert_eq!(config.seed_temperature, 0.05);

        // The environment wins over the CLI.
        unsafe { env::set_var("GRAPHMEM_RETRIEVAL_DAMPING", "0.9") };
        let config = retrieval_config(&root, &cli).unwrap();
        unsafe { env::remove_var("GRAPHMEM_RETRIEVAL_DAMPING") };
        assert_eq!(config.damping, 0.9);

        // CLI values are validated like any other source.
        let invalid = ConfigOverrides {
            retrieval: RetrievalOverrides {
                damping: Some(1.5),
                ..RetrievalOverrides::default()
            },
            ..ConfigOverrides::default()
        };
        assert!(retrieval_config(&root, &invalid).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
