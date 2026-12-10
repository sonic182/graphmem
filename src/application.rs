#[cfg(feature = "code")]
pub mod code;
mod health;
mod requests;
mod scopes;

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::Path,
};

use thiserror::Error;

pub use health::{HealthOptions, HealthReport, StaleMemory, TypeHealth};
pub use requests::{
    DEFAULT_GRAPH_DEPTH, DEFAULT_GRAPH_LIMIT, DEFAULT_LIST_LIMIT, DEFAULT_RECALL_LIMIT,
    GraphRequest, ListRequest, MAX_GRAPH_DEPTH, MAX_GRAPH_LIMIT, MAX_LIST_LIMIT, MAX_RECALL_LIMIT,
    RecallRequest,
};
pub use scopes::{ScopeEntry, ScopeListing};

use crate::{
    Database, Edge, Entity, EntityReference, GraphDirection, GraphPath, Memory, Relation, Scope,
    SearchResult, StorageError, StoreStats,
    domain::{
        AccessKind, AccessSource, edge_document, entity_document, personalized_pagerank,
        text_mentions,
    },
    infrastructure::config::{
        ConfigError, ConfigOverrides, EmbeddingConfig, RetrievalConfig, embedding_config,
        retrieval_config,
    },
    infrastructure::sqlite::{NewMemory, RecallEvent, VectorSink},
    infrastructure::{
        embedding::{EmbeddingError, EmbeddingModel, TokenCounter},
        embeddings::Embeddings,
    },
};

pub type Result<T> = std::result::Result<T, ApplicationError>;

#[derive(Debug, Error)]
pub enum ApplicationError {
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("{0} not found")]
    NotFound(&'static str),
    #[error(transparent)]
    Embedding(#[from] EmbeddingError),
    #[error(transparent)]
    Semantic(#[from] SemanticError),
    #[error(
        "embeddings are disabled; set [embedding] enabled = true (or unset GRAPHMEM_EMBEDDINGS) to reembed"
    )]
    EmbeddingsDisabled,
    #[error("embeddings are disabled; tokens are counted with the active embedding model")]
    TokensUnavailable,
    #[error("{0}")]
    InvalidRequest(String),
    #[error("scope must be global or repo:/absolute/path")]
    InvalidScope,
    #[error("cannot write to scope {scope}; writable scopes are {current} and global")]
    ReadOnlyScope { scope: String, current: String },
    #[cfg(feature = "code")]
    #[error("{0}")]
    Code(String),
}

pub const DEFAULT_MEMORY_TYPE: &str = "observation";

fn default_memory_type() -> String {
    DEFAULT_MEMORY_TYPE.to_owned()
}

/// Memories stored per transaction by [`MemoryService::remember_many`].
pub const REMEMBER_BATCH_SIZE: usize = 256;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RememberRequest {
    pub content: String,
    #[serde(default = "default_memory_type", alias = "type")]
    pub memory_type: String,
    #[serde(default)]
    pub importance: f64,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub entities: Vec<EntityReference>,
    #[serde(default)]
    pub relations: Vec<Relation>,
}

/// The fields `update` can change; `None` keeps the stored value.
#[derive(Debug, Default, Clone, PartialEq, serde::Deserialize)]
pub struct MemoryPatch {
    pub content: Option<String>,
    pub memory_type: Option<String>,
    pub importance: Option<f64>,
}

impl MemoryPatch {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// A memory with the scopes and entities it is attached to.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ListedMemory {
    #[serde(flatten)]
    pub memory: Memory,
    pub scopes: Vec<Scope>,
    pub entities: Vec<Entity>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct MemoryPage {
    pub memories: Vec<ListedMemory>,
    /// Pass as the offset of the next request; `None` on the last page.
    pub next_offset: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct MemoryDetails {
    pub memory: Memory,
    pub scopes: Vec<Scope>,
    pub entities: Vec<Entity>,
    /// Relations between the memory's own entities.
    pub relations: Vec<RelationDetails>,
}

pub struct RelateRequest {
    pub source: EntityReference,
    pub relation: String,
    pub target: EntityReference,
    pub metadata: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct RelationDetails {
    pub source: Entity,
    pub edge: Edge,
    pub target: Entity,
}

/// What a write stored, with the scopes it landed in and any embedding warnings.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct MemoryWrite {
    pub memory: Memory,
    pub scopes: Vec<Scope>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct RecallResults {
    pub results: Vec<SearchResult>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct GraphDetails {
    pub entity: Entity,
    pub paths: Vec<GraphPath>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ReembedStats {
    pub memories: usize,
    pub entities: usize,
    pub edges: usize,
    pub failures: Vec<String>,
}

/// What [`MemoryService::remember_many`] did, one outcome per request in order.
pub struct BulkRemember {
    pub outcomes: Vec<std::result::Result<Memory, String>>,
    pub warnings: Vec<String>,
}

pub struct MemoryService {
    database: Database,
    default_scope: String,
    embedding_config: EmbeddingConfig,
    retrieval_config: RetrievalConfig,
    embedder: Option<Embeddings>,
    access_source: AccessSource,
}

impl MemoryService {
    /// Opens the default store. Command-line overrides take priority over
    /// `config.toml` and built-in defaults, but not over environment variables.
    pub fn open_default(overrides: ConfigOverrides) -> Result<Self> {
        let database = Database::open_default()?;
        let data_dir = database.path().parent().ok_or(StorageError::Invalid {
            field: "database path",
            message: "has no parent directory",
        })?;
        Ok(Self {
            embedding_config: embedding_config(data_dir, &overrides)?,
            retrieval_config: retrieval_config(data_dir, &overrides)?,
            database,
            default_scope: scopes::current_scope(),
            embedder: None,
            access_source: AccessSource::default(),
        })
    }

    #[must_use]
    pub fn with_access_source(mut self, access_source: AccessSource) -> Self {
        self.access_source = access_source;
        self
    }

    /// The repository scope fixed when this service was opened, or global outside Git.
    pub fn default_scope(&self) -> &str {
        &self.default_scope
    }

    /// Resolve an explicit read selection; an empty selection uses the current scope.
    /// Storage queries also include global and legacy unscoped memories.
    pub fn read_scopes(&self, scopes: &[String]) -> Result<Vec<String>> {
        scopes::resolve(scopes, &self.default_scope)
    }

    fn write_scopes(&self, scopes: &[String]) -> Result<Vec<String>> {
        let resolved = self.read_scopes(scopes)?;
        for scope in &resolved {
            self.ensure_writable_scope(scope)?;
        }
        Ok(resolved)
    }

    /// Whether a canonical scope allows writes from this service's fixed context.
    pub fn scope_is_writable(&self, scope: &str) -> bool {
        scopes::is_writable(scope, &self.default_scope)
    }

    fn ensure_writable_scope(&self, scope: &str) -> Result<()> {
        scopes::ensure_writable(scope, &self.default_scope)
    }

    pub fn database_path(&self) -> &Path {
        self.database.path()
    }

    pub fn schema_version(&self) -> Result<i64> {
        Ok(self.database.schema_version()?)
    }

    pub fn stats(&self) -> Result<StoreStats> {
        Ok(self.database.stats()?)
    }

    /// Stores a memory and, when embeddings are enabled, its vectors in the
    /// same transaction. The model loads on first use; if it cannot load or
    /// embed, nothing is stored and the error is returned.
    pub fn remember(&mut self, request: RememberRequest) -> Result<MemoryWrite> {
        self.discard_embedding_warnings();
        let scopes = self.write_scopes(&request.scopes)?;
        let Self {
            database,
            embedding_config,
            embedder,
            ..
        } = self;
        let config: &EmbeddingConfig = embedding_config;
        let embedder = ensure_embedder(config, embedder, || {
            Embeddings::load(config, database.path())
        })?;
        let stored = write_with_vectors(embedder, |sink| {
            database.remember_with_graph_and_vectors(
                &request.content,
                &request.memory_type,
                request.importance,
                &scopes,
                &request.entities,
                &request.relations,
                sink,
            )
        });
        let warnings = self.take_embedding_warnings();
        let memory = stored?;
        Ok(MemoryWrite {
            scopes: self.database.list_memory_scopes(memory.id)?,
            memory,
            warnings,
        })
    }

    /// Stores many memories, [`REMEMBER_BATCH_SIZE`] per transaction, each
    /// with its vectors or not at all. A batch embeds all its texts in one
    /// model call before its transaction opens; a memory that cannot be stored
    /// or embedded is reported at its position and does not stop the others.
    /// When a transaction itself fails, every memory of its batch is reported
    /// and none is stored. Failing to load the model fails the whole call.
    pub fn remember_many(&mut self, requests: &[RememberRequest]) -> Result<BulkRemember> {
        self.discard_embedding_warnings();
        let mut outcomes: Vec<Option<std::result::Result<Memory, String>>> =
            requests.iter().map(|_| None).collect();
        let mut writable = Vec::new();
        for (index, request) in requests.iter().enumerate() {
            match self.write_scopes(&request.scopes) {
                Ok(scopes) => writable.push((index, scopes)),
                Err(error) => outcomes[index] = Some(Err(error.to_string())),
            }
        }
        if writable.is_empty() {
            return Ok(BulkRemember {
                outcomes: outcomes.into_iter().flatten().collect(),
                warnings: Vec::new(),
            });
        }
        let Self {
            database,
            embedding_config,
            embedder,
            ..
        } = self;
        let config: &EmbeddingConfig = embedding_config;
        let embedder = ensure_embedder(config, embedder, || {
            Embeddings::load(config, database.path())
        })?;
        for batch in writable.chunks(REMEMBER_BATCH_SIZE) {
            let drafts: Vec<NewMemory<'_>> = batch
                .iter()
                .map(|(index, scopes)| {
                    let request = &requests[*index];
                    NewMemory {
                        content: &request.content,
                        memory_type: &request.memory_type,
                        importance: request.importance,
                        scopes,
                        entities: &request.entities,
                        relations: &request.relations,
                    }
                })
                .collect();
            for ((index, _), outcome) in batch
                .iter()
                .zip(remember_batch(database, embedder, &drafts))
            {
                outcomes[*index] = Some(outcome);
            }
        }
        let warnings = self.take_embedding_warnings();
        Ok(BulkRemember {
            outcomes: outcomes.into_iter().flatten().collect(),
            warnings,
        })
    }

    /// List the selected scopes plus global, newest first, after validating the request.
    pub fn list(&self, request: &ListRequest) -> Result<Vec<Memory>> {
        request.validate()?;
        self.list_page(
            &request.scopes,
            request.memory_type.as_deref(),
            request.limit,
            request.offset,
        )
    }

    /// One page of [`Self::list`] with each memory's scopes and entities.
    pub fn list_with_details(&self, request: &ListRequest) -> Result<MemoryPage> {
        request.validate()?;
        // One extra row tells whether another page exists.
        let mut found = self.list_page(
            &request.scopes,
            request.memory_type.as_deref(),
            request.limit + 1,
            request.offset,
        )?;
        let next_offset = (found.len() > request.limit).then(|| request.offset + request.limit);
        found.truncate(request.limit);
        let ids = found.iter().map(|memory| memory.id).collect::<Vec<_>>();
        let mut scopes = self.scopes_for(&ids)?;
        let mut entities = self.entities_for(&ids)?;
        let memories = found
            .into_iter()
            .map(|memory| ListedMemory {
                scopes: scopes.remove(&memory.id).unwrap_or_default(),
                entities: entities.remove(&memory.id).unwrap_or_default(),
                memory,
            })
            .collect();
        Ok(MemoryPage {
            memories,
            next_offset,
        })
    }

    /// List the selected scopes plus global, newest first; default to the current scope.
    pub fn list_selected(&self, scopes: &[String], limit: usize) -> Result<Vec<Memory>> {
        self.list_page(scopes, None, limit, 0)
    }

    /// Like [`Self::list_selected`], with a case-insensitive `memory_type` filter and
    /// `offset` memories skipped. Listing never records an access.
    pub fn list_page(
        &self,
        scopes: &[String],
        memory_type: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<Memory>> {
        let scopes = self.read_scopes(scopes)?;
        Ok(self
            .database
            .list_memories_in_scopes_page(&scopes, memory_type, limit, offset)?)
    }

    pub fn list_all(&self) -> Result<Vec<Memory>> {
        Ok(self.database.list_all_memories()?)
    }

    /// Read a memory from the selected scopes plus global; None defaults to the current scope.
    pub fn show(&self, id: i64, scopes: Option<&[String]>) -> Result<MemoryDetails> {
        self.ensure_in_scopes(id, scopes)?;
        let memory = self
            .database
            .get_memory(id)?
            .ok_or(ApplicationError::NotFound("memory"))?;
        let scopes = self.database.list_memory_scopes(id)?;
        let entities = self.database.list_memory_entities(id)?;
        let by_id = entities
            .iter()
            .map(|entity| (entity.id, entity))
            .collect::<HashMap<_, _>>();
        let relations = self
            .database
            .list_memory_edges(id)?
            .into_iter()
            .filter_map(|edge| {
                Some(RelationDetails {
                    source: (*by_id.get(&edge.source_id)?).clone(),
                    target: (*by_id.get(&edge.target_id)?).clone(),
                    edge,
                })
            })
            .collect();
        Ok(MemoryDetails {
            memory,
            scopes,
            entities,
            relations,
        })
    }

    pub fn inspect(&mut self, id: i64, scopes: Option<&[String]>) -> Result<MemoryDetails> {
        let mut details = self.show(id, scopes)?;
        let read_scopes = self.read_scopes(scopes.unwrap_or_default())?;
        let (last_accessed_at, access_count) = self.database.record_recall(&RecallEvent {
            kind: AccessKind::Inspect,
            source: self.access_source,
            query: None,
            scopes: &read_scopes,
            limit: None,
            results: &[(id, None)],
        })?[0];
        details.memory.last_accessed_at = Some(last_accessed_at);
        details.memory.access_count = access_count;
        Ok(details)
    }

    /// Reading an unselected scope reports NotFound; mutations separately
    /// reject foreign associations with a clear read-only error.
    fn ensure_in_scopes(&self, id: i64, scopes: Option<&[String]>) -> Result<()> {
        let scopes = self.read_scopes(scopes.unwrap_or_default())?;
        if !self.database.memory_in_scopes(id, &scopes)? {
            return Err(ApplicationError::NotFound("memory"));
        }
        Ok(())
    }

    fn ensure_writable_memory(&self, id: i64, scopes: Option<&[String]>) -> Result<()> {
        let selection = self.write_scopes(scopes.unwrap_or_default())?;
        // All associations must be writable, including when global makes a shared memory readable.
        for scope in self.database.list_memory_scopes(id)? {
            self.ensure_writable_scope(&scope.name)?;
        }
        self.ensure_in_scopes(id, Some(&selection))
    }

    /// The active embedding model's tokenizer, from the local model cache.
    pub fn token_counter(&self) -> Result<TokenCounter> {
        if !self.embedding_config.enabled {
            return Err(ApplicationError::TokensUnavailable);
        }
        Ok(TokenCounter::load(&self.embedding_config)?)
    }

    /// Memories in the selected scopes whose content exceeds the model's token
    /// limit, as (id, token count), newest first. Does not record accesses.
    pub fn memories_over_token_limit(&self, scopes: &[String]) -> Result<Vec<(i64, usize)>> {
        let counter = self.token_counter()?;
        let Some(limit) = counter.limit() else {
            return Ok(Vec::new());
        };
        let mut over = Vec::new();
        for memory in self.list_page(scopes, None, usize::MAX, 0)? {
            let tokens = counter.count(&memory.content)?;
            if tokens > limit {
                over.push((memory.id, tokens));
            }
        }
        Ok(over)
    }

    pub fn scopes_for(&self, memory_ids: &[i64]) -> Result<HashMap<i64, Vec<Scope>>> {
        Ok(self.database.scopes_by_memory(memory_ids)?)
    }

    pub fn entities_for(&self, memory_ids: &[i64]) -> Result<HashMap<i64, Vec<Entity>>> {
        Ok(self.database.entities_by_memory(memory_ids)?)
    }

    /// The embedding configuration the service runs with, so a caller can read
    /// its metadata without loading the model or holding the service.
    pub fn embedding_config(&self) -> &EmbeddingConfig {
        &self.embedding_config
    }

    /// Returns and clears any truncation notice accumulated by embedding calls
    /// since the previous call. Embeddings ignore content past the model's
    /// `max_position_embeddings`, capped at `MAX_EMBEDDING_TOKENS`; callers
    /// surface this so a long memory is not mistaken for fully embedded.
    pub fn take_embedding_warnings(&self) -> Vec<String> {
        self.embedder
            .as_ref()
            .map(Embeddings::take_warnings)
            .unwrap_or_default()
    }

    /// Drops notices from earlier operations that never reported them, so
    /// they cannot show up in an unrelated result.
    fn discard_embedding_warnings(&self) {
        drop(self.take_embedding_warnings());
    }

    /// Ranks memories for a query. Embedding problems that degrade the result
    /// (a model that cannot load, truncated input) come back as warnings.
    pub fn recall(&mut self, request: &RecallRequest) -> Result<RecallResults> {
        self.discard_embedding_warnings();
        request.validate()?;
        let scopes = self.read_scopes(&request.scopes)?;
        let memory_type = request.memory_type.as_deref();
        let mut warnings = Vec::new();
        let found = if request.use_embeddings {
            self.search_with_scopes(
                &request.query,
                Some(&scopes),
                request.limit,
                memory_type,
                &mut warnings,
            )
        } else {
            self.lexical_search(&request.query, Some(&scopes), request.limit, memory_type)
        };
        warnings.extend(self.take_embedding_warnings());
        let results =
            self.record_search_accesses(&request.query, &scopes, request.limit, found?)?;
        Ok(RecallResults { results, warnings })
    }

    fn record_search_accesses(
        &mut self,
        query: &str,
        scopes: &[String],
        limit: usize,
        mut results: Vec<SearchResult>,
    ) -> Result<Vec<SearchResult>> {
        let returned = results
            .iter()
            .map(|result| (result.memory.id, Some(result.score)))
            .collect::<Vec<_>>();
        let accesses = self.database.record_recall(&RecallEvent {
            kind: AccessKind::Search,
            source: self.access_source,
            query: Some(query),
            scopes,
            limit: Some(limit),
            results: &returned,
        })?;
        for (result, (last_accessed_at, access_count)) in results.iter_mut().zip(accesses) {
            result.memory.last_accessed_at = Some(last_accessed_at);
            result.memory.access_count = access_count;
        }
        Ok(results)
    }

    /// `memory_type` narrows the candidates before ranking, like the scope
    /// filter. It applies to the scoped path only; `scopes: None` searches
    /// every memory and ignores it.
    fn search_with_scopes(
        &mut self,
        query: &str,
        scopes: Option<&[String]>,
        limit: usize,
        memory_type: Option<&str>,
        warnings: &mut Vec<String>,
    ) -> Result<Vec<SearchResult>> {
        match self.semantic_search(query, scopes, limit, memory_type) {
            Ok(Some(results)) => Ok(results),
            Ok(None) => self.lexical_search(query, scopes, limit, memory_type),
            Err(SemanticError::Embedding(error)) => {
                tracing::warn!(%error, "embedding unavailable; using lexical recall");
                warnings.push(format!(
                    "embedding unavailable; using lexical recall: {error}"
                ));
                self.lexical_search(query, scopes, limit, memory_type)
            }
            Err(SemanticError::Storage(error)) => Err(error.into()),
        }
    }

    fn semantic_search(
        &mut self,
        query: &str,
        scopes: Option<&[String]>,
        limit: usize,
        memory_type: Option<&str>,
    ) -> std::result::Result<Option<Vec<SearchResult>>, SemanticError> {
        let Self {
            database,
            embedding_config,
            retrieval_config,
            embedder,
            ..
        } = self;
        let config: &EmbeddingConfig = embedding_config;
        let embedder = match ensure_embedder(config, embedder, || {
            Embeddings::load(config, database.path())
        }) {
            Ok(Some(embedder)) => embedder,
            Ok(None) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        semantic_results(
            database,
            embedder,
            retrieval_config,
            query,
            scopes,
            limit,
            memory_type,
        )
    }

    pub fn reembed_all(
        &mut self,
        mut progress: impl FnMut(&str, usize, usize),
    ) -> Result<ReembedStats> {
        if !self.embedding_config.enabled {
            return Err(ApplicationError::EmbeddingsDisabled);
        }
        let Self {
            database,
            embedding_config,
            embedder,
            ..
        } = self;
        if embedder.is_none() {
            *embedder = Some(Embeddings::load(embedding_config, database.path())?);
        }
        let embedder = embedder.as_ref().expect("embedder just loaded");

        let mut stats = ReembedStats {
            memories: 0,
            entities: 0,
            edges: 0,
            failures: Vec::new(),
        };

        // Embed in chunks; a failing chunk is retried item by item so the
        // report still names each failing record.
        let batch_size = embedder.batch_size();
        let memories = database.list_all_memories()?;
        progress("memories", 0, memories.len());
        for (index, chunk) in memories.chunks(batch_size).enumerate() {
            if fill_missing_vectors(database, embedder, chunk, &[], &[]).is_ok() {
                stats.memories += chunk.len();
            } else {
                for (offset, memory) in chunk.iter().enumerate() {
                    match memory_vector(database, embedder, memory.id, &memory.content) {
                        Ok(_) => stats.memories += 1,
                        Err(error) => stats
                            .failures
                            .push(format!("memory {}: {error}", memory.id)),
                    }
                    progress("memories", index * batch_size + offset + 1, memories.len());
                }
                continue;
            }
            progress("memories", index * batch_size + chunk.len(), memories.len());
        }

        let entities = database.list_entities()?;
        progress("entities", 0, entities.len());
        for (index, chunk) in entities.chunks(batch_size).enumerate() {
            if fill_missing_vectors(database, embedder, &[], chunk, &[]).is_ok() {
                stats.entities += chunk.len();
            } else {
                for (offset, entity) in chunk.iter().enumerate() {
                    match entity_vector(database, embedder, entity) {
                        Ok(_) => stats.entities += 1,
                        Err(error) => stats
                            .failures
                            .push(format!("entity {}: {error}", entity.id)),
                    }
                    progress("entities", index * batch_size + offset + 1, entities.len());
                }
                continue;
            }
            progress("entities", index * batch_size + chunk.len(), entities.len());
        }
        let entities_by_id: HashMap<i64, &Entity> =
            entities.iter().map(|entity| (entity.id, entity)).collect();

        let mut edges = database.list_all_edges()?;
        edges.retain(|edge| {
            let linked = entities_by_id.contains_key(&edge.source_id)
                && entities_by_id.contains_key(&edge.target_id);
            if !linked {
                stats
                    .failures
                    .push(format!("edge {}: source or target entity missing", edge.id));
            }
            linked
        });
        progress("edges", 0, edges.len());
        for (index, chunk) in edges.chunks(batch_size).enumerate() {
            if fill_missing_vectors(database, embedder, &[], &entities, chunk).is_ok() {
                stats.edges += chunk.len();
            } else {
                for (offset, edge) in chunk.iter().enumerate() {
                    let source = entities_by_id[&edge.source_id];
                    let target = entities_by_id[&edge.target_id];
                    match edge_vector(database, embedder, edge, source, target) {
                        Ok(_) => stats.edges += 1,
                        Err(error) => stats.failures.push(format!("edge {}: {error}", edge.id)),
                    }
                    progress("edges", index * batch_size + offset + 1, edges.len());
                }
                continue;
            }
            progress("edges", index * batch_size + chunk.len(), edges.len());
        }

        Ok(stats)
    }

    fn lexical_search(
        &self,
        query: &str,
        scopes: Option<&[String]>,
        limit: usize,
        memory_type: Option<&str>,
    ) -> Result<Vec<SearchResult>> {
        let Some(scopes) = scopes else {
            return Ok(self.database.search_memories(query, None, limit)?);
        };
        let proximate_names = self.graph_proximate_names(query)?;
        Ok(self.database.search_memories_in_scopes(
            query,
            scopes,
            limit,
            &proximate_names,
            memory_type,
        )?)
    }

    fn graph_proximate_names(&self, query: &str) -> Result<Vec<String>> {
        let entities = self.database.list_entities()?;
        let matched = entities
            .iter()
            .filter(|entity| text_mentions(query, &entity.canonical_name));
        let mut names = Vec::new();
        for entity in matched {
            names.push(entity.canonical_name.clone());
            let paths = self
                .database
                .graph_paths(entity.id, GraphDirection::Both, 1, 25)?;
            for path in paths {
                for hop in path.hops {
                    names.push(hop.entity.canonical_name);
                }
            }
        }
        names.sort();
        names.dedup();
        Ok(names)
    }

    /// Replaces the fields that are `Some` and keeps the rest. Changed content
    /// is re-embedded in the same transaction as the update, so a model that
    /// cannot load or embed leaves the memory untouched, exactly as `remember`
    /// stores nothing on an embedding failure. A change that leaves the content
    /// alone never loads the model and keeps the stored vector. Only the current
    /// scope and global are writable; every association must satisfy this rule.
    pub fn update(
        &mut self,
        id: i64,
        content: Option<String>,
        memory_type: Option<String>,
        importance: Option<f64>,
        scopes: Option<&[String]>,
    ) -> Result<MemoryWrite> {
        self.discard_embedding_warnings();
        let updated = self.apply_update(id, content, memory_type, importance, scopes);
        let warnings = self.take_embedding_warnings();
        let memory = updated?;
        Ok(MemoryWrite {
            scopes: self.database.list_memory_scopes(id)?,
            memory,
            warnings,
        })
    }

    fn apply_update(
        &mut self,
        id: i64,
        content: Option<String>,
        memory_type: Option<String>,
        importance: Option<f64>,
        scopes: Option<&[String]>,
    ) -> Result<Memory> {
        self.ensure_writable_memory(id, scopes)?;
        let current = self
            .database
            .get_memory(id)?
            .ok_or(ApplicationError::NotFound("memory"))?;
        let stored_content = current.content;
        let content = content.unwrap_or_else(|| stored_content.clone());
        let memory_type = memory_type.unwrap_or(current.memory_type);
        let importance = importance.unwrap_or(current.importance);

        // memory_type and importance are not part of the embedded document, so
        // a metadata-only change must not need the model, and must not throw
        // away a vector that is still correct.
        if content == stored_content {
            if !self
                .database
                .update_memory(id, &content, &memory_type, importance)?
            {
                return Err(ApplicationError::NotFound("memory"));
            }
            return self
                .database
                .get_memory(id)?
                .ok_or(ApplicationError::NotFound("memory"));
        }

        let Self {
            database,
            embedding_config,
            embedder,
            ..
        } = self;
        let config: &EmbeddingConfig = embedding_config;
        let embedder = ensure_embedder(config, embedder, || {
            Embeddings::load(config, database.path())
        })?;
        let updated = write_with_vectors(embedder, |sink| {
            database.update_memory_with_vector(id, &content, &memory_type, importance, sink)
        })?;
        if !updated {
            return Err(ApplicationError::NotFound("memory"));
        }
        database
            .get_memory(id)?
            .ok_or(ApplicationError::NotFound("memory"))
    }

    /// Delete a memory only when all its scopes are writable from this service.
    pub fn forget(&self, id: i64, scopes: Option<&[String]>) -> Result<()> {
        self.ensure_writable_memory(id, scopes)?;
        if self.database.delete_memory(id)? {
            Ok(())
        } else {
            Err(ApplicationError::NotFound("memory"))
        }
    }

    /// Flush the store only if every memory belongs exclusively to writable scopes.
    pub fn flush(&mut self) -> Result<()> {
        let current = &self.default_scope;
        self.database
            .flush_with_scope_check(|scope| scopes::ensure_writable(scope, current))
    }

    pub fn scopes(&self) -> Result<Vec<Scope>> {
        Ok(self.database.list_scopes()?)
    }

    /// Stores a relation and embeds its entities and edge. Entity and edge
    /// rows are not transactional here; on an embedding error they stay
    /// without vectors (a retry reuses them) and the error is returned.
    pub fn relate(&mut self, request: RelateRequest) -> Result<RelationDetails> {
        let source = self.find_or_create_entity(request.source)?;
        let target = self.find_or_create_entity(request.target)?;
        let edge =
            match self
                .database
                .get_edge_by_endpoints(source.id, &request.relation, target.id)?
            {
                Some(edge) => edge,
                None => self.database.create_edge(
                    source.id,
                    &request.relation,
                    target.id,
                    request.metadata.as_deref(),
                )?,
            };
        let details = RelationDetails {
            source,
            edge,
            target,
        };
        let Self {
            database,
            embedding_config,
            embedder,
            ..
        } = self;
        let config: &EmbeddingConfig = embedding_config;
        if let Some(embedder) = ensure_embedder(config, embedder, || {
            Embeddings::load(config, database.path())
        })? {
            fill_missing_vectors(
                database,
                embedder,
                &[],
                &[details.source.clone(), details.target.clone()],
                std::slice::from_ref(&details.edge),
            )?;
        }
        Ok(details)
    }

    pub fn graph(&self, request: GraphRequest) -> Result<GraphDetails> {
        request.validate()?;
        let entity = self.find_entity(request.entity)?;
        Ok(GraphDetails {
            paths: self.database.graph_paths(
                entity.id,
                request.direction,
                request.max_depth,
                request.limit,
            )?,
            entity,
        })
    }

    pub fn entities(&self) -> Result<Vec<Entity>> {
        Ok(self.database.list_entities()?)
    }

    pub fn delete_entity(&self, id: i64) -> Result<()> {
        if self.database.delete_entity(id)? {
            Ok(())
        } else {
            Err(ApplicationError::NotFound("entity"))
        }
    }

    fn find_entity(&self, entity: EntityReference) -> Result<Entity> {
        let kind = entity.kind.trim().to_lowercase();
        let canonical_name = entity.name.trim().to_lowercase();
        self.database
            .get_entity_by_canonical(&kind, &canonical_name)?
            .ok_or(ApplicationError::NotFound("entity"))
    }

    fn find_or_create_entity(&self, entity: EntityReference) -> Result<Entity> {
        let kind = entity.kind.trim().to_lowercase();
        let name = entity.name.trim();
        let canonical_name = name.to_lowercase();
        match self
            .database
            .get_entity_by_canonical(&kind, &canonical_name)?
        {
            Some(entity) => Ok(entity),
            None => Ok(self.database.create_entity(&kind, name, &canonical_name)?),
        }
    }
}

/// Runs a write that embeds inside its transaction without holding the
/// database write lock while the model works: a first pass only records the
/// documents the write asks for and rolls back, they are embedded, and the
/// real pass is handed those vectors. A write that asks for none (such as a
/// metadata-only update) finishes in the first pass. A write may ask for
/// documents several times, as a batch of memories does; each distinct text is
/// embedded once.
///
/// The price is a second pass over the write: its validation, graph inserts
/// and lookups, a few milliseconds of SQLite work. The alternative, embedding
/// inside the transaction, holds the write lock for as long as a server or a
/// first model load takes, and `VectorSink` cannot be fed beforehand because
/// which entities and edges still lack vectors is only known inside the
/// transaction.
fn write_with_vectors<M: EmbeddingModel, T>(
    embedder: Option<&M>,
    mut write: impl FnMut(
        Option<VectorSink<'_, SemanticError>>,
    ) -> std::result::Result<T, SemanticError>,
) -> std::result::Result<T, SemanticError> {
    let Some(embedder) = embedder else {
        return write(None);
    };
    let revision = revision_key(embedder);
    let planned: RefCell<Vec<String>> = RefCell::new(Vec::new());
    let mut plan = |documents: &[&str]| -> std::result::Result<Vec<Vec<f32>>, SemanticError> {
        planned
            .borrow_mut()
            .extend(documents.iter().map(|text| (*text).to_owned()));
        Err(EmbeddingError::EmptyEmbedding.into())
    };
    let first = write(Some(VectorSink {
        model: embedder.model_name(),
        revision: &revision,
        embed: &mut plan,
    }));
    let documents = planned.take();
    if documents.is_empty() {
        return first;
    }
    let mut seen = HashSet::new();
    let documents: Vec<String> = documents
        .into_iter()
        .filter(|text| seen.insert(text.clone()))
        .collect();
    let texts: Vec<&str> = documents.iter().map(String::as_str).collect();
    let vectors = embedder.embed_documents(&texts)?;
    if vectors.len() != documents.len() {
        return Err(EmbeddingError::VectorCount {
            expected: documents.len(),
            actual: vectors.len(),
        }
        .into());
    }
    let known: HashMap<String, Vec<f32>> = documents.into_iter().zip(vectors).collect();
    // A document the first pass did not ask for means the store changed in
    // between; embedding it here is slow but correct.
    let mut replay = |wanted: &[&str]| -> std::result::Result<Vec<Vec<f32>>, SemanticError> {
        wanted
            .iter()
            .map(|text| match known.get(*text) {
                Some(vector) => Ok(vector.clone()),
                None => Ok(embedder.embed_document(text)?),
            })
            .collect()
    };
    write(Some(VectorSink {
        model: embedder.model_name(),
        revision: &revision,
        embed: &mut replay,
    }))
}

/// Embedding failures in a row after which the rest of a batch is not retried:
/// the model or server is down, and each retry would only wait out a timeout.
const SYSTEMIC_EMBEDDING_FAILURES: usize = 3;

/// One batch of [`MemoryService::remember_many`]: planned, embedded and
/// stored through [`write_with_vectors`]. If the model fails on the batch, each
/// memory is tried on its own so the one it cannot embed is the one reported,
/// until it keeps failing and the rest of the batch is reported without a try.
fn remember_batch<M: EmbeddingModel>(
    database: &mut Database,
    embedder: Option<&M>,
    drafts: &[NewMemory<'_>],
) -> Vec<std::result::Result<Memory, String>> {
    let error = match write_batch(database, embedder, drafts) {
        Ok(outcomes) => return outcomes,
        Err(SemanticError::Embedding(error)) if drafts.len() > 1 => error,
        Err(error) => return drafts.iter().map(|_| Err(error.to_string())).collect(),
    };
    let mut message = error.to_string();
    let mut streak = 0;
    let mut outcomes = Vec::with_capacity(drafts.len());
    for draft in drafts {
        if streak >= SYSTEMIC_EMBEDDING_FAILURES {
            outcomes.push(Err(format!(
                "{message} (not retried after {streak} embedding failures in a row)"
            )));
            continue;
        }
        match write_batch(database, embedder, std::slice::from_ref(draft)) {
            Ok(mut stored) => {
                streak = 0;
                outcomes.append(&mut stored);
            }
            Err(error) => {
                streak += usize::from(matches!(error, SemanticError::Embedding(_)));
                message = error.to_string();
                outcomes.push(Err(message.clone()));
            }
        }
    }
    outcomes
}

fn write_batch<M: EmbeddingModel>(
    database: &mut Database,
    embedder: Option<&M>,
    drafts: &[NewMemory<'_>],
) -> std::result::Result<Vec<std::result::Result<Memory, String>>, SemanticError> {
    write_with_vectors(embedder, |sink| {
        Ok(database.remember_many_with_vectors(drafts, sink))
    })
}

#[derive(Debug, Error)]
pub enum SemanticError {
    #[error(transparent)]
    Embedding(#[from] EmbeddingError),
    #[error(transparent)]
    Storage(#[from] StorageError),
}

pub(crate) fn semantic_results<M: EmbeddingModel>(
    database: &Database,
    embedder: &M,
    retrieval: &RetrievalConfig,
    query: &str,
    scopes: Option<&[String]>,
    limit: usize,
    memory_type: Option<&str>,
) -> std::result::Result<Option<Vec<SearchResult>>, SemanticError> {
    let query_vector = embedder.embed_query(query)?;
    let memories = match scopes {
        Some(scopes) => database.list_memories_in_scopes(scopes, memory_type)?,
        None => database.list_all_memories()?,
    };
    if memories.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let entities = database.list_entities()?;
    let edges = database.list_all_edges()?;
    let (memory_vectors, entity_vectors, edge_vectors) =
        fill_missing_vectors(database, embedder, &memories, &entities, &edges)?;
    let mut entity_nodes = HashMap::new();
    for (index, entity) in entities.iter().enumerate() {
        entity_nodes.insert(entity.id, memories.len() + index);
    }
    let mut adjacency = vec![Vec::new(); memories.len() + entities.len()];
    let mut memory_scores = Vec::new();
    let mut entity_scores = Vec::new();
    let mut edge_scores = Vec::new();
    let mut edge_endpoints = Vec::new();
    let mut anchors = Vec::new();

    let memory_ids = memories.iter().map(|memory| memory.id).collect::<Vec<_>>();
    let mut memory_entities = database.entities_by_memory(&memory_ids)?;
    for (index, memory) in memories.iter().enumerate() {
        let vector = match memory_vectors.get(&memory.id) {
            Some(vector) => std::borrow::Cow::Borrowed(vector),
            None => std::borrow::Cow::Owned(memory_vector(
                database,
                embedder,
                memory.id,
                &memory.content,
            )?),
        };
        memory_scores.push((index, dot_product(&query_vector, &vector)));
        for entity in memory_entities.remove(&memory.id).unwrap_or_default() {
            if let Some(&entity_node) = entity_nodes.get(&entity.id) {
                add_link(&mut adjacency, index, entity_node);
            }
        }
    }

    for entity in &entities {
        let node = entity_nodes[&entity.id];
        let vector = match entity_vectors.get(&entity.id) {
            Some(vector) => std::borrow::Cow::Borrowed(vector),
            None => std::borrow::Cow::Owned(entity_vector(database, embedder, entity)?),
        };
        entity_scores.push((node, dot_product(&query_vector, &vector)));
        if text_mentions(query, &entity.canonical_name) {
            anchors.push((node, retrieval.entity_anchor_weight));
        }
    }

    for edge in edges {
        let Some(&source_node) = entity_nodes.get(&edge.source_id) else {
            continue;
        };
        let Some(&target_node) = entity_nodes.get(&edge.target_id) else {
            continue;
        };
        add_link(&mut adjacency, source_node, target_node);
        let source = &entities[source_node - memories.len()];
        let target = &entities[target_node - memories.len()];
        let vector = match edge_vectors.get(&edge.id) {
            Some(vector) => std::borrow::Cow::Borrowed(vector),
            None => {
                std::borrow::Cow::Owned(edge_vector(database, embedder, &edge, source, target)?)
            }
        };
        edge_scores.push((edge_endpoints.len(), dot_product(&query_vector, &vector)));
        edge_endpoints.push((source_node, target_node));
    }

    let mut memory_seeds = sharpen(
        memory_scores,
        retrieval.seed_top_k,
        retrieval.seed_temperature,
    );
    let mut graph_seeds = sharpen(
        entity_scores,
        retrieval.seed_top_k,
        retrieval.seed_temperature,
    );
    for (edge, weight) in sharpen(
        edge_scores,
        retrieval.seed_top_k,
        retrieval.seed_temperature,
    ) {
        let (source_node, target_node) = edge_endpoints[edge];
        graph_seeds.push((source_node, weight * 0.5));
        graph_seeds.push((target_node, weight * 0.5));
    }
    scale(&mut graph_seeds, 1.0 - retrieval.memory_seed_weight);
    graph_seeds.extend(anchors);
    scale(&mut memory_seeds, retrieval.memory_seed_weight);
    memory_seeds.extend(graph_seeds);
    if memory_seeds.is_empty() {
        return Ok(None);
    }

    let rank = personalized_pagerank(
        &adjacency,
        &memory_seeds,
        retrieval.damping,
        PAGERANK_ITERATIONS,
    );
    let mut results = memories
        .into_iter()
        .enumerate()
        .filter_map(|(index, memory)| {
            (rank[index] > 0.0).then_some(SearchResult {
                memory,
                score: rank[index],
            })
        })
        .collect::<Vec<_>>();
    results.sort_by(|left, right| {
        right
            .score
            .total_cmp(&left.score)
            .then_with(|| right.memory.importance.total_cmp(&left.memory.importance))
            .then_with(|| right.memory.updated_at.cmp(&left.memory.updated_at))
            .then_with(|| right.memory.id.cmp(&left.memory.id))
    });
    results.truncate(limit);
    Ok(Some(results))
}

/// Loads the model on first use. `Ok(None)` means embeddings are disabled.
/// A failed load is not cached, so the next call retries it: a transient
/// network or disk failure does not disable embeddings for the rest of the
/// process. A successful load is reused for the lifetime of the service.
fn ensure_embedder<'a, E>(
    config: &EmbeddingConfig,
    slot: &'a mut Option<E>,
    load: impl Fn() -> std::result::Result<E, EmbeddingError>,
) -> std::result::Result<Option<&'a E>, EmbeddingError> {
    if !config.enabled {
        return Ok(None);
    }
    if slot.is_none() {
        *slot = Some(load()?);
    }
    Ok(slot.as_ref())
}

/// Embeds and stores, in one model call per kind, every given memory,
/// entity, and edge that has no vector for the current model yet. Edges
/// whose endpoints are not in `entities` are skipped.
type VectorMap = HashMap<i64, Vec<f32>>;

fn fill_missing_vectors<M: EmbeddingModel>(
    database: &Database,
    embedder: &M,
    memories: &[Memory],
    entities: &[Entity],
    edges: &[Edge],
) -> std::result::Result<(VectorMap, VectorMap, VectorMap), SemanticError> {
    let model = embedder.model_name();
    let revision = revision_key(embedder);

    let memory_ids = memories.iter().map(|memory| memory.id).collect::<Vec<_>>();
    let mut memory_vectors = database.memory_embeddings(&memory_ids, model, &revision)?;
    let mut pending = Vec::new();
    for memory in memories {
        if !memory_vectors.contains_key(&memory.id) {
            pending.push((memory.id, memory.content.clone()));
        }
    }
    for ((id, _), vector) in pending.iter().zip(embed_pending(embedder, &pending)?) {
        database.store_memory_embedding(*id, model, &revision, &vector)?;
        memory_vectors.insert(*id, vector);
    }

    let entity_ids = entities.iter().map(|entity| entity.id).collect::<Vec<_>>();
    let mut entity_vectors = database.entity_embeddings(&entity_ids, model, &revision)?;
    let mut pending = Vec::new();
    for entity in entities {
        if !entity_vectors.contains_key(&entity.id) {
            pending.push((entity.id, entity_document(entity)));
        }
    }
    for ((id, _), vector) in pending.iter().zip(embed_pending(embedder, &pending)?) {
        database.store_entity_embedding(*id, model, &revision, &vector)?;
        entity_vectors.insert(*id, vector);
    }

    let entities_by_id: HashMap<i64, &Entity> =
        entities.iter().map(|entity| (entity.id, entity)).collect();
    let edge_ids = edges.iter().map(|edge| edge.id).collect::<Vec<_>>();
    let mut edge_vectors = database.edge_embeddings(&edge_ids, model, &revision)?;
    let mut pending = Vec::new();
    for edge in edges {
        let (Some(source), Some(target)) = (
            entities_by_id.get(&edge.source_id),
            entities_by_id.get(&edge.target_id),
        ) else {
            continue;
        };
        if !edge_vectors.contains_key(&edge.id) {
            pending.push((edge.id, edge_document(edge, source, target)));
        }
    }
    for ((id, _), vector) in pending.iter().zip(embed_pending(embedder, &pending)?) {
        database.store_edge_embedding(*id, model, &revision, &vector)?;
        edge_vectors.insert(*id, vector);
    }
    Ok((memory_vectors, entity_vectors, edge_vectors))
}

fn embed_pending<M: EmbeddingModel>(
    embedder: &M,
    pending: &[(i64, String)],
) -> std::result::Result<Vec<Vec<f32>>, EmbeddingError> {
    if pending.is_empty() {
        return Ok(Vec::new());
    }
    let documents = pending
        .iter()
        .map(|(_, document)| document.as_str())
        .collect::<Vec<_>>();
    let vectors = embedder.embed_documents(&documents)?;
    if vectors.len() != documents.len() {
        return Err(EmbeddingError::VectorCount {
            expected: documents.len(),
            actual: vectors.len(),
        });
    }
    Ok(vectors)
}

fn memory_vector<M: EmbeddingModel>(
    database: &Database,
    embedder: &M,
    memory_id: i64,
    content: &str,
) -> std::result::Result<Vec<f32>, SemanticError> {
    let revision = revision_key(embedder);
    if let Some(vector) = database.memory_embedding(memory_id, embedder.model_name(), &revision)? {
        return Ok(vector);
    }
    let vector = embedder.embed_document(content)?;
    database.store_memory_embedding(memory_id, embedder.model_name(), &revision, &vector)?;
    Ok(vector)
}

fn entity_vector<M: EmbeddingModel>(
    database: &Database,
    embedder: &M,
    entity: &Entity,
) -> std::result::Result<Vec<f32>, SemanticError> {
    let revision = revision_key(embedder);
    if let Some(vector) = database.entity_embedding(entity.id, embedder.model_name(), &revision)? {
        return Ok(vector);
    }
    let vector = embedder.embed_document(&entity_document(entity))?;
    database.store_entity_embedding(entity.id, embedder.model_name(), &revision, &vector)?;
    Ok(vector)
}

fn edge_vector<M: EmbeddingModel>(
    database: &Database,
    embedder: &M,
    edge: &Edge,
    source: &Entity,
    target: &Entity,
) -> std::result::Result<Vec<f32>, SemanticError> {
    let revision = revision_key(embedder);
    if let Some(vector) = database.edge_embedding(edge.id, embedder.model_name(), &revision)? {
        return Ok(vector);
    }
    let vector = embedder.embed_document(&edge_document(edge, source, target))?;
    database.store_edge_embedding(edge.id, embedder.model_name(), &revision, &vector)?;
    Ok(vector)
}

// Stored vectors are keyed by model and revision only, so a change to the text
// built by domain::entity_document or domain::edge_document must bump this or stale vectors
// silently survive.
const DOCUMENT_FORMAT: &str = "d1";
const PAGERANK_ITERATIONS: usize = 32;

fn revision_key<M: EmbeddingModel>(embedder: &M) -> String {
    format!("{}#{DOCUMENT_FORMAT}", embedder.revision())
}

fn sharpen(mut scored: Vec<(usize, f64)>, top_k: usize, temperature: f64) -> Vec<(usize, f64)> {
    scored.retain(|(_, score)| score.is_finite());
    scored.sort_by(|left, right| right.1.total_cmp(&left.1));
    scored.truncate(top_k);
    let Some(&(_, best)) = scored.first() else {
        return Vec::new();
    };
    scored
        .into_iter()
        .map(|(key, score)| (key, ((score - best) / temperature).exp()))
        .collect()
}

fn scale(seeds: &mut [(usize, f64)], weight: f64) {
    let total = seeds.iter().map(|(_, seed)| seed).sum::<f64>();
    if total <= 0.0 {
        return;
    }
    for (_, seed) in seeds {
        *seed = *seed / total * weight;
    }
}

fn add_link(adjacency: &mut [Vec<usize>], first: usize, second: usize) {
    if first == second {
        return;
    }
    adjacency[first].push(second);
    adjacency[second].push(first);
}

fn dot_product(left: &[f32], right: &[f32]) -> f64 {
    left.iter()
        .zip(right)
        .map(|(left, right)| f64::from(*left) * f64::from(*right))
        .sum()
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    use std::cell::Cell;

    use crate::{
        Database, EntityReference, Relation,
        domain::AccessSource,
        infrastructure::config::{EmbeddingConfig, RetrievalConfig},
        infrastructure::embedding::{EmbeddingError, EmbeddingModel},
        infrastructure::sqlite::{NewMemory, VectorSink},
    };

    use super::{
        MemoryService, RecallRequest, SemanticError, ensure_embedder, fill_missing_vectors,
        remember_batch, revision_key, semantic_results, write_with_vectors,
    };

    /// Counts `embed_documents` calls; vectors come from `FakeEmbedder`.
    #[derive(Default)]
    struct CountingEmbedder {
        calls: Cell<usize>,
    }

    impl EmbeddingModel for CountingEmbedder {
        fn model_name(&self) -> &str {
            FakeEmbedder.model_name()
        }

        fn revision(&self) -> &str {
            FakeEmbedder.revision()
        }

        fn embed_query(&self, query: &str) -> Result<Vec<f32>, EmbeddingError> {
            FakeEmbedder.embed_query(query)
        }

        fn embed_document(&self, document: &str) -> Result<Vec<f32>, EmbeddingError> {
            FakeEmbedder.embed_document(document)
        }

        fn embed_documents(&self, documents: &[&str]) -> Result<Vec<Vec<f32>>, EmbeddingError> {
            self.calls.set(self.calls.get() + 1);
            documents
                .iter()
                .map(|document| FakeEmbedder.embed_document(document))
                .collect()
        }
    }

    /// Records every `embed_documents` batch and every single-document call.
    #[derive(Default)]
    struct RecordingEmbedder {
        batches: std::cell::RefCell<Vec<Vec<String>>>,
        singles: std::cell::RefCell<Vec<String>>,
        fail: Cell<bool>,
        reject: Cell<Option<&'static str>>,
        calls: Cell<usize>,
    }

    impl RecordingEmbedder {
        fn vector(text: &str) -> Vec<f32> {
            vec![text.len() as f32, 1.0]
        }
    }

    impl EmbeddingModel for RecordingEmbedder {
        fn model_name(&self) -> &str {
            "test-model"
        }

        fn revision(&self) -> &str {
            "test-revision"
        }

        fn embed_query(&self, query: &str) -> Result<Vec<f32>, EmbeddingError> {
            Ok(Self::vector(query))
        }

        fn embed_document(&self, document: &str) -> Result<Vec<f32>, EmbeddingError> {
            self.singles.borrow_mut().push(document.to_owned());
            Ok(Self::vector(document))
        }

        fn embed_documents(&self, documents: &[&str]) -> Result<Vec<Vec<f32>>, EmbeddingError> {
            self.calls.set(self.calls.get() + 1);
            let rejected = self
                .reject
                .get()
                .is_some_and(|word| documents.iter().any(|text| text.contains(word)));
            if self.fail.get() || rejected {
                return Err(EmbeddingError::EmptyEmbedding);
            }
            self.batches
                .borrow_mut()
                .push(documents.iter().map(|text| (*text).to_owned()).collect());
            Ok(documents.iter().map(|text| Self::vector(text)).collect())
        }
    }

    fn remember_through_plan(
        database: &mut Database,
        embedder: &RecordingEmbedder,
        content: impl Fn(usize) -> &'static str,
    ) -> Result<crate::Memory, SemanticError> {
        let mut pass = 0;
        write_with_vectors(Some(embedder), |sink| {
            pass += 1;
            database.remember_with_graph_and_vectors(
                content(pass),
                "fact",
                0.0,
                &["global".to_owned()],
                &[],
                &[api_depends_on_retry()],
                sink,
            )
        })
    }

    #[test]
    fn a_write_embeds_once_before_its_transaction_and_stores_every_vector() {
        let root = temp_root("plan-success");
        let mut database = Database::open(&root.join("memory.sqlite")).expect("database opens");
        let embedder = RecordingEmbedder::default();
        let revision = revision_key(&embedder);

        let memory = remember_through_plan(&mut database, &embedder, |_| "plan me").unwrap();

        let batches = embedder.batches.borrow();
        assert_eq!(batches.len(), 1, "one embed call for the whole write");
        assert_eq!(batches[0].len(), 4, "memory, two entities and an edge");
        assert!(embedder.singles.borrow().is_empty());
        assert!(
            database
                .memory_embedding(memory.id, "test-model", &revision)
                .unwrap()
                .is_some()
        );
        for entity in database.list_entities().unwrap() {
            assert!(
                database
                    .entity_embedding(entity.id, "test-model", &revision)
                    .unwrap()
                    .is_some()
            );
        }
        let edge = &database.list_all_edges().unwrap()[0];
        assert!(
            database
                .edge_embedding(edge.id, "test-model", &revision)
                .unwrap()
                .is_some()
        );
        let stats = database.stats().unwrap();
        assert_eq!((stats.memories, stats.entities, stats.edges), (1, 2, 1));
        drop(database);
        fs::remove_dir_all(root).expect("test database is removed");
    }

    #[test]
    fn a_write_commits_nothing_when_the_embedder_fails() {
        let root = temp_root("plan-failure");
        let mut database = Database::open(&root.join("memory.sqlite")).expect("database opens");
        let embedder = RecordingEmbedder::default();
        embedder.fail.set(true);

        assert!(remember_through_plan(&mut database, &embedder, |_| "never stored").is_err());

        let stats = database.stats().unwrap();
        assert_eq!((stats.memories, stats.entities, stats.edges), (0, 0, 0));
        drop(database);
        fs::remove_dir_all(root).expect("test database is removed");
    }

    fn draft<'a>(
        content: &'a str,
        scopes: &'a [String],
        relations: &'a [Relation],
    ) -> NewMemory<'a> {
        NewMemory {
            content,
            memory_type: "fact",
            importance: 0.0,
            scopes,
            entities: &[],
            relations,
        }
    }

    #[test]
    fn a_batch_embeds_every_text_once_stores_each_memory_with_its_vector_and_reports_the_bad_one() {
        let root = temp_root("bulk-batch");
        let mut database = Database::open(&root.join("memory.sqlite")).expect("database opens");
        let embedder = RecordingEmbedder::default();
        let revision = revision_key(&embedder);
        let (global, shared) = (["global".to_owned()], [api_depends_on_retry()]);
        let drafts = [
            draft("first", &global, &shared),
            draft("", &global, &[]),
            draft("second", &global, &shared),
        ];

        let outcomes = remember_batch(&mut database, Some(&embedder), &drafts);

        assert!(outcomes[0].is_ok() && outcomes[2].is_ok());
        assert!(outcomes[1].is_err(), "an empty memory is rejected alone");
        let batches = embedder.batches.borrow();
        assert_eq!(batches.len(), 1, "one embed call for the whole batch");
        assert_eq!(
            batches[0].len(),
            5,
            "two memories and the shared two entities and edge, once each"
        );
        let stats = database.stats().unwrap();
        assert_eq!((stats.memories, stats.entities, stats.edges), (2, 2, 1));
        for memory in outcomes.iter().flatten() {
            assert!(
                database
                    .memory_embedding(memory.id, "test-model", &revision)
                    .unwrap()
                    .is_some()
            );
        }
        drop(database);
        fs::remove_dir_all(root).expect("test database is removed");
    }

    #[test]
    fn a_memory_the_model_cannot_embed_is_not_stored_and_does_not_stop_its_batch() {
        let root = temp_root("bulk-atomic");
        let mut database = Database::open(&root.join("memory.sqlite")).expect("database opens");
        let embedder = RecordingEmbedder::default();
        embedder.reject.set(Some("poison"));
        let (global, relations) = (["global".to_owned()], [api_depends_on_retry()]);
        let drafts = [
            draft("fine", &global, &[]),
            draft("poison pill", &global, &relations),
            draft("also fine", &global, &[]),
        ];

        let outcomes = remember_batch(&mut database, Some(&embedder), &drafts);

        assert_eq!(
            outcomes.iter().map(Result::is_ok).collect::<Vec<_>>(),
            [true, false, true]
        );
        let stats = database.stats().unwrap();
        assert_eq!(
            (stats.memories, stats.entities, stats.edges),
            (2, 0, 0),
            "the rejected memory leaves no memory, entity or edge behind"
        );
        drop(database);
        fs::remove_dir_all(root).expect("test database is removed");
    }

    #[test]
    fn a_model_that_keeps_failing_is_not_retried_for_every_memory_of_the_batch() {
        let root = temp_root("bulk-systemic");
        let mut database = Database::open(&root.join("memory.sqlite")).expect("database opens");
        let embedder = RecordingEmbedder::default();
        embedder.fail.set(true);
        let global = ["global".to_owned()];
        let drafts: Vec<_> = (0..8).map(|_| draft("anything", &global, &[])).collect();

        let outcomes = remember_batch(&mut database, Some(&embedder), &drafts);

        assert!(outcomes.iter().all(Result::is_err));
        assert_eq!(embedder.calls.get(), 1 + 3, "the batch, then three retries");
        assert!(outcomes[7].as_ref().unwrap_err().contains("not retried"));
        assert_eq!(database.stats().unwrap().memories, 0);
        drop(database);
        fs::remove_dir_all(root).expect("test database is removed");
    }

    #[test]
    fn a_document_the_plan_missed_is_embedded_live_and_stored() {
        let root = temp_root("plan-missed");
        let mut database = Database::open(&root.join("memory.sqlite")).expect("database opens");
        let embedder = RecordingEmbedder::default();
        let revision = revision_key(&embedder);

        // The second pass asks for other content, as if the store had changed.
        let memory = remember_through_plan(&mut database, &embedder, |pass| {
            if pass == 1 {
                "planned"
            } else {
                "changed meanwhile"
            }
        })
        .unwrap();

        assert_eq!(memory.content, "changed meanwhile");
        assert_eq!(*embedder.singles.borrow(), ["changed meanwhile"]);
        assert_eq!(embedder.batches.borrow().len(), 1);
        assert_eq!(
            database
                .memory_embedding(memory.id, "test-model", &revision)
                .unwrap(),
            Some(RecordingEmbedder::vector("changed meanwhile"))
        );
        drop(database);
        fs::remove_dir_all(root).expect("test database is removed");
    }

    #[test]
    fn a_metadata_only_update_finishes_in_the_plan_pass_and_no_embedder_skips_it() {
        let root = temp_root("plan-metadata");
        let mut database = Database::open(&root.join("memory.sqlite")).expect("database opens");
        let embedder = RecordingEmbedder::default();
        let memory = database
            .remember_with_graph(
                "same content",
                "fact",
                0.0,
                &["global".to_owned()],
                &[],
                &[],
            )
            .unwrap();
        let mut passes = 0;

        let updated = write_with_vectors(Some(&embedder), |sink| {
            passes += 1;
            database.update_memory_with_vector(memory.id, "same content", "decision", 0.5, sink)
        })
        .unwrap();

        assert!(updated);
        assert_eq!(passes, 1, "committed in the first pass");
        assert!(embedder.batches.borrow().is_empty() && embedder.singles.borrow().is_empty());
        assert_eq!(
            database.get_memory(memory.id).unwrap().unwrap().memory_type,
            "decision"
        );

        let mut passes = 0;
        write_with_vectors::<RecordingEmbedder, _>(None, |sink| {
            passes += 1;
            assert!(sink.is_none());
            Ok(())
        })
        .unwrap();
        assert_eq!(passes, 1);
        drop(database);
        fs::remove_dir_all(root).expect("test database is removed");
    }

    fn temp_root(label: &str) -> std::path::PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is valid")
            .as_nanos();
        std::env::temp_dir().join(format!("graphmem-{label}-{}-{nonce}", std::process::id()))
    }

    fn api_depends_on_retry() -> Relation {
        Relation {
            source: EntityReference {
                kind: "component".to_owned(),
                name: "api".to_owned(),
            },
            relation: "depends_on".to_owned(),
            target: EntityReference {
                kind: "solution".to_owned(),
                name: "retry".to_owned(),
            },
            metadata: None,
        }
    }

    #[test]
    fn remember_stores_memory_entity_and_edge_vectors_in_one_call() {
        let root = temp_root("remember-vectors");
        let mut database = Database::open(&root.join("memory.sqlite")).expect("database opens");
        let embedder = CountingEmbedder::default();
        let revision = revision_key(&embedder);
        let mut embed = |documents: &[&str]| -> Result<_, SemanticError> {
            Ok(embedder.embed_documents(documents)?)
        };
        let memory = database
            .remember_with_graph_and_vectors(
                "semantic seed",
                "fact",
                0.0,
                &["global".to_owned()],
                &[],
                &[api_depends_on_retry()],
                Some(VectorSink {
                    model: "test-model",
                    revision: &revision,
                    embed: &mut embed,
                }),
            )
            .expect("memory is stored");

        assert_eq!(embedder.calls.get(), 1);
        let has = |vector: Option<Vec<f32>>| vector.is_some();
        assert!(has(database
            .memory_embedding(memory.id, "test-model", &revision)
            .unwrap()));
        for entity in database.list_entities().unwrap() {
            assert!(has(database
                .entity_embedding(entity.id, "test-model", &revision)
                .unwrap()));
        }
        let edge = &database.list_all_edges().unwrap()[0];
        assert!(has(database
            .edge_embedding(edge.id, "test-model", &revision)
            .unwrap()));
        drop(database);
        fs::remove_dir_all(root).expect("test database is removed");
    }

    #[test]
    fn remember_stores_nothing_when_embedding_fails() {
        let root = temp_root("remember-rollback");
        let mut database = Database::open(&root.join("memory.sqlite")).expect("database opens");
        let mut embed = |_: &[&str]| -> Result<Vec<Vec<f32>>, SemanticError> {
            Err(EmbeddingError::EmptyEmbedding.into())
        };
        let result = database.remember_with_graph_and_vectors(
            "never stored",
            "fact",
            0.0,
            &["global".to_owned()],
            &[],
            &[api_depends_on_retry()],
            Some(VectorSink {
                model: "test-model",
                revision: "r",
                embed: &mut embed,
            }),
        );

        assert!(result.is_err());
        let stats = database.stats().unwrap();
        assert_eq!((stats.memories, stats.entities, stats.edges), (0, 0, 0));
        drop(database);
        fs::remove_dir_all(root).expect("test database is removed");
    }

    #[test]
    fn update_reembeds_the_memory_in_one_transaction() {
        let root = temp_root("update-vectors");
        let mut database = Database::open(&root.join("memory.sqlite")).expect("database opens");
        let embedder = CountingEmbedder::default();
        let revision = revision_key(&embedder);
        let mut embed = |documents: &[&str]| -> Result<_, SemanticError> {
            Ok(embedder.embed_documents(documents)?)
        };
        let memory = database
            .remember_with_graph_and_vectors(
                "semantic seed for the upload path",
                "fact",
                0.0,
                &["global".to_owned()],
                &[],
                &[],
                Some(VectorSink {
                    model: "test-model",
                    revision: &revision,
                    embed: &mut embed,
                }),
            )
            .expect("memory is stored");
        let before = database
            .memory_embedding(memory.id, "test-model", &revision)
            .unwrap()
            .expect("memory is embedded");

        let mut embed = |documents: &[&str]| -> Result<_, SemanticError> {
            Ok(embedder.embed_documents(documents)?)
        };
        let updated = database
            .update_memory_with_vector(
                memory.id,
                "drop the upload queue entirely",
                "decision",
                0.9,
                Some(VectorSink {
                    model: "test-model",
                    revision: &revision,
                    embed: &mut embed,
                }),
            )
            .expect("memory is updated");

        assert!(updated);
        let stored = database.get_memory(memory.id).unwrap().unwrap();
        assert_eq!(stored.content, "drop the upload queue entirely");
        assert_eq!(stored.memory_type, "decision");
        let after = database
            .memory_embedding(memory.id, "test-model", &revision)
            .unwrap()
            .expect("updated memory is re-embedded");
        assert_ne!(before, after);
        drop(database);
        fs::remove_dir_all(root).expect("test database is removed");
    }

    #[test]
    fn metadata_only_update_keeps_the_vector_and_never_loads_the_model() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is valid")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "graphmem-metadata-update-test-{}-{nonce}",
            std::process::id()
        ));
        let mut service = MemoryService {
            database: Database::open(&root.join("memory.sqlite")).expect("database opens"),
            retrieval_config: RetrievalConfig::default(),
            default_scope: "global".to_owned(),
            access_source: AccessSource::default(),
            embedding_config: EmbeddingConfig {
                // Loading this model would fail (and try to download it), so a
                // metadata-only update reaching the embedder cannot pass here.
                enabled: true,
                model: "missing-model".to_owned(),
                revision: "main".to_owned(),
                cache_dir: root.join("models"),
                backend: "cpu".to_owned(),
                batch_size: None,
                hub: Default::default(),
            },
            embedder: None,
        };
        let memory = service
            .database
            .remember_with_graph(
                "retry the upload",
                "fact",
                0.0,
                &["global".to_owned()],
                &[],
                &[],
            )
            .expect("memory is stored");
        service
            .database
            .store_memory_embedding(memory.id, "test-model", "r", &[1.0, 0.0])
            .expect("memory is embedded");

        let updated = service
            .update(
                memory.id,
                None,
                Some("decision".to_owned()),
                Some(0.9),
                None,
            )
            .expect("a metadata-only update does not need the model")
            .memory;

        assert_eq!(updated.content, "retry the upload");
        assert_eq!(updated.memory_type, "decision");
        assert_eq!(updated.importance, 0.9);
        assert!(updated.updated_at >= memory.updated_at);
        assert_eq!(
            service
                .database
                .memory_embedding(memory.id, "test-model", "r")
                .unwrap(),
            Some(vec![1.0, 0.0]),
            "a category or importance change must not discard a valid vector"
        );

        // Changing the content does still invalidate the vector.
        service
            .database
            .update_memory(memory.id, "drop the upload queue", "decision", 0.9)
            .expect("content is updated");
        assert_eq!(
            service
                .database
                .memory_embedding(memory.id, "test-model", "r")
                .unwrap(),
            None
        );
        drop(service);
        fs::remove_dir_all(root).expect("test database is removed");
    }

    #[test]
    fn update_stores_nothing_when_embedding_fails() {
        let root = temp_root("update-rollback");
        let mut database = Database::open(&root.join("memory.sqlite")).expect("database opens");
        let memory = database
            .remember_with_graph(
                "retry the upload",
                "fact",
                0.0,
                &["global".to_owned()],
                &[],
                &[],
            )
            .expect("memory is stored");
        database
            .store_memory_embedding(memory.id, "test-model", "r", &[1.0, 0.0])
            .expect("memory is embedded");
        let mut embed = |_: &[&str]| -> Result<Vec<Vec<f32>>, SemanticError> {
            Err(EmbeddingError::EmptyEmbedding.into())
        };

        let result = database.update_memory_with_vector(
            memory.id,
            "never stored",
            "decision",
            0.9,
            Some(VectorSink {
                model: "test-model",
                revision: "r",
                embed: &mut embed,
            }),
        );

        assert!(result.is_err());
        let stored = database.get_memory(memory.id).unwrap().unwrap();
        assert_eq!(stored.content, "retry the upload");
        assert_eq!(stored.memory_type, "fact");
        assert_eq!(
            database
                .memory_embedding(memory.id, "test-model", "r")
                .unwrap(),
            Some(vec![1.0, 0.0])
        );
        drop(database);
        fs::remove_dir_all(root).expect("test database is removed");
    }

    #[test]
    fn fill_missing_vectors_batches_each_kind_and_skips_cached_rows() {
        let root = temp_root("fill-vectors");
        let mut database = Database::open(&root.join("memory.sqlite")).expect("database opens");
        for content in ["first", "second", "third"] {
            database
                .remember_with_graph(
                    content,
                    "fact",
                    0.0,
                    &["global".to_owned()],
                    &[],
                    &[api_depends_on_retry()],
                )
                .expect("memory is stored");
        }
        let memories = database.list_all_memories().unwrap();
        let entities = database.list_entities().unwrap();
        let edges = database.list_all_edges().unwrap();
        let embedder = CountingEmbedder::default();

        fill_missing_vectors(&database, &embedder, &memories, &entities, &edges).unwrap();
        assert_eq!(
            embedder.calls.get(),
            3,
            "one call each for memories, entities, edges"
        );

        fill_missing_vectors(&database, &embedder, &memories, &entities, &edges).unwrap();
        assert_eq!(
            embedder.calls.get(),
            3,
            "cached rows are not embedded again"
        );
        drop(database);
        fs::remove_dir_all(root).expect("test database is removed");
    }

    #[test]
    fn ensure_embedder_retries_a_failed_load_and_reuses_a_successful_one() {
        let config = EmbeddingConfig {
            enabled: true,
            model: "test-model".to_owned(),
            revision: "main".to_owned(),
            cache_dir: std::path::PathBuf::from("unused"),
            backend: "cpu".to_owned(),
            batch_size: None,
            hub: Default::default(),
        };
        let attempts = Cell::new(0);
        let load = || {
            attempts.set(attempts.get() + 1);
            if attempts.get() == 1 {
                Err(EmbeddingError::Backend("transient failure".to_owned()))
            } else {
                Ok(7u32)
            }
        };

        let mut slot: Option<u32> = None;
        assert!(ensure_embedder(&config, &mut slot, load).is_err());
        assert!(
            slot.is_none(),
            "a failed load must not poison the slot for the rest of the process"
        );
        assert_eq!(
            ensure_embedder(&config, &mut slot, load).unwrap(),
            Some(&7u32),
            "the next call retries the load"
        );
        assert_eq!(attempts.get(), 2);
        assert!(ensure_embedder(&config, &mut slot, load).is_ok());
        assert_eq!(attempts.get(), 2, "a loaded model is not reloaded");

        let disabled = EmbeddingConfig {
            enabled: false,
            ..config
        };
        let mut slot: Option<u32> = None;
        assert!(
            ensure_embedder(&disabled, &mut slot, || {
                panic!("a disabled embedder must not load")
            })
            .unwrap()
            .is_none()
        );
    }

    struct FakeEmbedder;

    impl EmbeddingModel for FakeEmbedder {
        fn model_name(&self) -> &str {
            "test-model"
        }

        fn revision(&self) -> &str {
            "test-revision"
        }

        fn embed_query(&self, _: &str) -> Result<Vec<f32>, EmbeddingError> {
            Ok(vec![1.0, 0.0])
        }

        fn embed_document(&self, document: &str) -> Result<Vec<f32>, EmbeddingError> {
            Ok(
                if document.contains("semantic seed") || document.contains("api depends_on retry") {
                    vec![1.0, 0.0]
                } else {
                    vec![0.0, 1.0]
                },
            )
        }
    }

    #[test]
    fn lexical_override_skips_embedding_initialization() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is valid")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "graphmem-lexical-override-test-{}-{nonce}",
            std::process::id()
        ));
        let mut service = MemoryService {
            database: Database::open(&root.join("memory.sqlite")).expect("database opens"),
            retrieval_config: RetrievalConfig::default(),
            default_scope: "global".to_owned(),
            access_source: AccessSource::default(),
            embedding_config: EmbeddingConfig {
                enabled: true,
                model: "missing-model".to_owned(),
                revision: "main".to_owned(),
                cache_dir: root.join("models"),
                backend: "cpu".to_owned(),
                batch_size: None,
                hub: Default::default(),
            },
            embedder: None,
        };
        // Stored directly: `remember` would load (and try to download) the model.
        service
            .database
            .remember_with_graph(
                "lexical comparison needle",
                "test",
                0.0,
                &["global".to_owned()],
                &[],
                &[],
            )
            .expect("memory is stored");

        let recalled = service
            .recall(&RecallRequest {
                scopes: vec!["global".to_owned()],
                use_embeddings: false,
                ..RecallRequest::new("lexical comparison needle")
            })
            .expect("lexical recall succeeds");

        assert_eq!(recalled.results.len(), 1);
        assert!(recalled.warnings.is_empty());
        assert!(service.embedder.is_none());
        drop(service);
        fs::remove_dir_all(root).expect("test data directory is removed");
    }

    #[test]
    fn a_model_that_cannot_load_falls_back_to_lexical_recall_with_a_warning() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is valid")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "graphmem-fallback-warning-test-{}-{nonce}",
            std::process::id()
        ));
        let mut service = MemoryService {
            database: Database::open(&root.join("memory.sqlite")).expect("database opens"),
            retrieval_config: RetrievalConfig::default(),
            default_scope: "global".to_owned(),
            access_source: AccessSource::default(),
            embedding_config: EmbeddingConfig {
                enabled: true,
                model: "missing-model".to_owned(),
                revision: "main".to_owned(),
                cache_dir: root.join("models"),
                backend: "unsupported".to_owned(),
                batch_size: None,
                hub: Default::default(),
            },
            embedder: None,
        };
        service
            .database
            .remember_with_graph(
                "fallback needle",
                "test",
                0.0,
                &["global".to_owned()],
                &[],
                &[],
            )
            .expect("memory is stored");

        let recalled = service
            .recall(&RecallRequest::new("fallback needle"))
            .expect("recall falls back to lexical ranking");

        assert_eq!(recalled.results.len(), 1);
        assert_eq!(
            recalled.warnings,
            [
                "embedding unavailable; using lexical recall: unsupported embedding backend: unsupported"
            ]
        );
        drop(service);
        fs::remove_dir_all(root).expect("test data directory is removed");
    }

    #[test]
    fn semantic_pagerank_retrieves_multi_hop_memories_without_crossing_scopes() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is valid")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "graphmem-semantic-test-{}-{nonce}",
            std::process::id()
        ));
        let mut database = Database::open(&root.join("memory.sqlite")).expect("database opens");
        let api = EntityReference {
            kind: "component".to_owned(),
            name: "api".to_owned(),
        };
        let retry = EntityReference {
            kind: "solution".to_owned(),
            name: "retry".to_owned(),
        };
        let seed = database
            .remember_with_graph(
                "semantic seed",
                "fact",
                0.0,
                &["repo:/a".to_owned()],
                std::slice::from_ref(&api),
                &[Relation {
                    source: api.clone(),
                    relation: "depends_on".to_owned(),
                    target: retry.clone(),
                    metadata: None,
                }],
            )
            .expect("seed is stored");
        let linked = database
            .remember_with_graph(
                "multi hop detail",
                "fact",
                0.0,
                &["repo:/a".to_owned()],
                std::slice::from_ref(&retry),
                &[],
            )
            .expect("linked memory is stored");
        let excluded = database
            .remember_with_graph(
                "private detail",
                "fact",
                0.0,
                &["repo:/b".to_owned()],
                &[retry],
                &[],
            )
            .expect("excluded memory is stored");

        let results = semantic_results(
            &database,
            &FakeEmbedder,
            &RetrievalConfig::default(),
            "different wording",
            Some(&["repo:/a".to_owned()]),
            10,
            None,
        )
        .expect("semantic recall succeeds")
        .expect("semantic recall has seeds");
        let ids = results
            .iter()
            .map(|result| result.memory.id)
            .collect::<Vec<_>>();
        assert!(ids.contains(&seed.id));
        assert!(ids.contains(&linked.id));
        assert!(!ids.contains(&excluded.id));

        let filtered = semantic_results(
            &database,
            &FakeEmbedder,
            &RetrievalConfig::default(),
            "different wording",
            Some(&["repo:/a".to_owned()]),
            10,
            Some("FACT"),
        )
        .expect("filtered recall succeeds")
        .expect("filtered recall has seeds");
        assert_eq!(filtered.len(), results.len(), "case-insensitive type match");
        assert!(
            semantic_results(
                &database,
                &FakeEmbedder,
                &RetrievalConfig::default(),
                "different wording",
                Some(&["repo:/a".to_owned()]),
                10,
                Some("decision"),
            )
            .expect("unmatched recall succeeds")
            .is_none_or(|results| results.is_empty()),
            "a type nothing was stored under returns no memories"
        );
        let revision = revision_key(&FakeEmbedder);
        assert!(
            database
                .memory_embedding(seed.id, "test-model", &revision)
                .unwrap()
                .is_some()
        );
        assert!(
            database
                .edge_embedding(1, "test-model", &revision)
                .unwrap()
                .is_some()
        );
        drop(database);
        fs::remove_dir_all(root).expect("test database is removed");
    }
}
