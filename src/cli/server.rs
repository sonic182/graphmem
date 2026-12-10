use clap::Subcommand;
use graphmem::infrastructure::config::ConfigOverrides;

use super::CliResult;

#[derive(Subcommand)]
pub enum ServerCommand {
    /// Start the embedding server in the background; no-op if it already runs.
    Start,
    /// Stop the server; no-op if it is not running.
    Stop,
    /// Stop and start the server, picking up a changed model or configuration.
    Restart,
    /// Print the server's pid, socket, model, uptime and idle time; exit 3 if it is not running.
    Status,
    /// Run the server in the foreground (for systemd, launchd or debugging).
    Run,
}

#[cfg(not(unix))]
pub fn run(_command: ServerCommand, _overrides: ConfigOverrides) -> CliResult {
    Err(super::invalid(
        "gmem server is not supported on Windows yet",
    ))
}

#[cfg(unix)]
pub use unix::run;

#[cfg(unix)]
mod unix {
    use std::io::Write;

    use graphmem::{
        Database,
        infrastructure::{
            config::{EmbeddingConfig, embedding_config},
            server::{self, Hello, ServerError, ServerPaths, StartOutcome, StopOutcome},
        },
    };

    use super::{CliResult, ConfigOverrides, ServerCommand};

    pub fn run(command: ServerCommand, overrides: ConfigOverrides) -> CliResult {
        let database_path = Database::default_path()?;
        let data_dir = database_path
            .parent()
            .ok_or("the data directory is unknown")?;
        let data_dir = std::path::absolute(data_dir)?;
        let paths = ServerPaths::new(&data_dir);
        let config = || embedding_config(&data_dir, &overrides);
        match command {
            ServerCommand::Run => server::run(&paths, config()?)?,
            ServerCommand::Start => start(&paths, &serving_config(config()?)?, &overrides)?,
            ServerCommand::Stop => stop(&paths)?,
            ServerCommand::Restart => {
                let config = serving_config(config()?)?;
                stop(&paths)?;
                start(&paths, &config, &overrides)?;
            }
            ServerCommand::Status => {
                let hello = server::status(&paths)?.ok_or(ServerError::NotRunning)?;
                print_status(&paths, &hello)?;
            }
        }
        Ok(())
    }

    /// The configuration a started server needs; stop and status read none.
    fn serving_config(
        config: EmbeddingConfig,
    ) -> Result<EmbeddingConfig, Box<dyn std::error::Error>> {
        if !config.enabled {
            return Err(crate::cli::invalid(
                "embeddings are disabled (GRAPHMEM_EMBEDDINGS or [embedding] enabled); the server has nothing to serve",
            ));
        }
        Ok(config)
    }

    fn describe(hello: &Hello) -> String {
        format!("pid {}, model {}", hello.pid, hello.model)
    }

    fn start(
        paths: &ServerPaths,
        config: &EmbeddingConfig,
        overrides: &ConfigOverrides,
    ) -> CliResult {
        let extra_args: Vec<String> = overrides
            .embedding_batch_size
            .into_iter()
            .flat_map(|size| ["--embedding-batch-size".to_owned(), size.to_string()])
            .collect();
        let mut out = std::io::stdout().lock();
        match server::start(paths, config, &extra_args)? {
            StartOutcome::Started(hello) => writeln!(out, "started: {}", describe(&hello))?,
            StartOutcome::AlreadyRunning(hello) => {
                writeln!(out, "already running: {}", describe(&hello))?;
            }
        }
        Ok(())
    }

    fn stop(paths: &ServerPaths) -> CliResult {
        let mut out = std::io::stdout().lock();
        match server::stop(paths)? {
            StopOutcome::Stopped { pid } => writeln!(out, "stopped: pid {pid}")?,
            StopOutcome::NotRunning => writeln!(out, "not running")?,
        }
        Ok(())
    }

    fn print_status(paths: &ServerPaths, hello: &Hello) -> CliResult {
        let mut out = std::io::stdout().lock();
        writeln!(out, "running")?;
        writeln!(out, "pid: {}", hello.pid)?;
        writeln!(out, "socket: {}", paths.socket.display())?;
        writeln!(out, "model: {} (revision {})", hello.model, hello.revision)?;
        if hello.backend.is_empty() {
            writeln!(out, "backend: unknown")?;
        } else {
            writeln!(out, "backend: {}", hello.backend)?;
        }
        match hello.dimensions {
            Some(dimensions) => writeln!(out, "dimensions: {dimensions}")?,
            None => writeln!(out, "dimensions: unknown until the model is loaded")?,
        }
        writeln!(out, "uptime: {}s", hello.uptime_secs)?;
        writeln!(out, "idle: {}s", hello.idle_secs)?;
        Ok(())
    }
}
