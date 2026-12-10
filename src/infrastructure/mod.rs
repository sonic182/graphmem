#[cfg(feature = "code")]
pub mod code_index;
pub mod config;
pub mod embedding;
pub mod embeddings;
pub mod file_lock;
pub mod logging;
mod migrations;
pub mod model_cache;
mod modernbert;
#[cfg(feature = "code")]
pub mod outline;
pub mod repository;
pub mod server;
pub mod sqlite;
