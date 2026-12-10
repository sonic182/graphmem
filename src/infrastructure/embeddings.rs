//! The embedding model a command uses: the running embedding server when
//! there is one for this configuration, otherwise the model loaded in-process.

use std::path::Path;

#[cfg(unix)]
use crate::infrastructure::server::RemoteEmbedder;
use crate::infrastructure::{
    config::EmbeddingConfig,
    embedding::{Embedder, EmbeddingError, EmbeddingModel},
};

pub enum Embeddings {
    Local(Box<Embedder>),
    #[cfg(unix)]
    Remote(Box<RemoteEmbedder>),
}

impl Embeddings {
    /// With no server socket in the data directory (or `GRAPHMEM_SERVER=off`)
    /// this loads the model now, exactly as before; otherwise the server is
    /// tried on first use and the model loads only if it cannot serve.
    #[cfg_attr(not(unix), allow(unused_variables))]
    pub fn load(config: &EmbeddingConfig, database_path: &Path) -> Result<Self, EmbeddingError> {
        #[cfg(unix)]
        if let Some(remote) = database_path
            .parent()
            .and_then(|data_dir| RemoteEmbedder::discover(config, data_dir))
        {
            return Ok(Self::Remote(Box::new(remote)));
        }
        Embedder::load(config).map(|embedder| Self::Local(Box::new(embedder)))
    }

    pub fn batch_size(&self) -> usize {
        match self {
            Self::Local(embedder) => embedder.batch_size(),
            #[cfg(unix)]
            Self::Remote(remote) => remote.batch_size(),
        }
    }

    /// Returns and clears the notices of recent embedding calls: truncation
    /// and, with a server, why it was not used.
    pub fn take_warnings(&self) -> Vec<String> {
        match self {
            Self::Local(embedder) => embedder.take_truncation_warning().into_iter().collect(),
            #[cfg(unix)]
            Self::Remote(remote) => remote.take_warnings(),
        }
    }

    fn model(&self) -> &dyn EmbeddingModel {
        match self {
            Self::Local(embedder) => embedder.as_ref(),
            #[cfg(unix)]
            Self::Remote(remote) => remote.as_ref(),
        }
    }
}

impl EmbeddingModel for Embeddings {
    fn model_name(&self) -> &str {
        self.model().model_name()
    }

    fn revision(&self) -> &str {
        self.model().revision()
    }

    fn embed_query(&self, query: &str) -> Result<Vec<f32>, EmbeddingError> {
        self.model().embed_query(query)
    }

    fn embed_document(&self, document: &str) -> Result<Vec<f32>, EmbeddingError> {
        self.model().embed_document(document)
    }

    fn embed_documents(&self, documents: &[&str]) -> Result<Vec<Vec<f32>>, EmbeddingError> {
        self.model().embed_documents(documents)
    }
}
