//! Read request shapes with their defaults and validation.

use super::{ApplicationError, Result};
use crate::{EntityReference, GraphDirection};

pub const DEFAULT_LIST_LIMIT: usize = 50;
pub const MAX_LIST_LIMIT: usize = 100;
pub const DEFAULT_RECALL_LIMIT: usize = 10;
pub const MAX_RECALL_LIMIT: usize = 100;
pub const DEFAULT_GRAPH_DEPTH: usize = 1;
pub const MAX_GRAPH_DEPTH: usize = 3;
pub const DEFAULT_GRAPH_LIMIT: usize = 25;
pub const MAX_GRAPH_LIMIT: usize = 100;

fn ensure_between(name: &str, value: usize, max: usize) -> Result<()> {
    if (1..=max).contains(&value) {
        return Ok(());
    }
    Err(ApplicationError::InvalidRequest(format!(
        "{name} must be between 1 and {max}"
    )))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListRequest {
    pub scopes: Vec<String>,
    pub memory_type: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

impl Default for ListRequest {
    fn default() -> Self {
        Self {
            scopes: Vec::new(),
            memory_type: None,
            limit: DEFAULT_LIST_LIMIT,
            offset: 0,
        }
    }
}

impl ListRequest {
    pub fn validate(&self) -> Result<()> {
        ensure_between("limit", self.limit, MAX_LIST_LIMIT)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecallRequest {
    pub query: String,
    pub scopes: Vec<String>,
    pub memory_type: Option<String>,
    pub limit: usize,
    pub use_embeddings: bool,
}

impl RecallRequest {
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            scopes: Vec::new(),
            memory_type: None,
            limit: DEFAULT_RECALL_LIMIT,
            use_embeddings: true,
        }
    }

    pub fn validate(&self) -> Result<()> {
        ensure_between("limit", self.limit, MAX_RECALL_LIMIT)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphRequest {
    pub entity: EntityReference,
    pub direction: GraphDirection,
    pub max_depth: usize,
    pub limit: usize,
}

impl GraphRequest {
    pub fn new(entity: EntityReference) -> Self {
        Self {
            entity,
            direction: GraphDirection::Both,
            max_depth: DEFAULT_GRAPH_DEPTH,
            limit: DEFAULT_GRAPH_LIMIT,
        }
    }

    pub fn validate(&self) -> Result<()> {
        ensure_between("max_depth", self.max_depth, MAX_GRAPH_DEPTH)?;
        ensure_between("limit", self.limit, MAX_GRAPH_LIMIT)
    }
}
