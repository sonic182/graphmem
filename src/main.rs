mod cli;
mod tui;

fn main() {
    if let Err(error) = init_logging() {
        eprintln!("logging unavailable: {error}");
    }
    if let Err(error) = cli::run() {
        if cli::is_broken_pipe(error.as_ref()) {
            return;
        }
        tracing::error!(%error, "graphmem command failed");
        eprintln!("error: {error}");
        std::process::exit(cli::exit_code(error.as_ref()));
    }
}

fn init_logging() -> std::io::Result<()> {
    let path = graphmem::Database::default_path()
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    let data_dir = path.parent().expect("default database path has a parent");
    graphmem::infrastructure::logging::init(data_dir)?;
    tracing::info!(path = %graphmem::infrastructure::logging::log_path(data_dir).display(), "logging initialized");
    Ok(())
}
