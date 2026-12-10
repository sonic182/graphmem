use std::path::Path;

use rusqlite::Connection;

use super::{
    file_lock::FileLock,
    sqlite::{Result, now_millis},
};

const MIGRATIONS: &[(i64, &str)] = &[
    (1, include_str!("../../migrations/0001_initial.sql")),
    (2, include_str!("../../migrations/0002_recall_log.sql")),
    (
        3,
        include_str!("../../migrations/0003_recall_source_agent.sql"),
    ),
];

/// Applies pending migrations. Processes opening an old store at the same time
/// take turns on a lock file next to the database, so each migration runs once.
pub fn run(connection: &mut Connection, database: &Path) -> Result<()> {
    let latest = MIGRATIONS.last().map_or(0, |&(version, _)| version);
    if applied_version(connection) >= latest {
        return Ok(());
    }
    let mut lock_path = database.as_os_str().to_owned();
    lock_path.push(".migrate.lock");
    let _lock = FileLock::exclusive(
        Path::new(&lock_path),
        "waiting for another gmem process to migrate the database",
    )?;
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
             version INTEGER PRIMARY KEY,
             applied_at INTEGER NOT NULL
         );",
    )?;
    for &(version, sql) in MIGRATIONS {
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if version <= schema_version(&transaction)? {
            continue;
        }
        transaction.execute_batch(sql)?;
        transaction.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
            rusqlite::params![version, now_millis()?],
        )?;
        transaction.commit()?;
    }
    Ok(())
}

/// The newest applied version, or 0 when the store has no migration table yet.
fn applied_version(connection: &Connection) -> i64 {
    schema_version(connection).unwrap_or(0)
}

pub fn schema_version(connection: &Connection) -> Result<i64> {
    Ok(connection.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |row| row.get(0),
    )?)
}
