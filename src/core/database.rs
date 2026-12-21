//! The Postgres connection pool, and the transactions services run repository calls in.

use std::str::FromStr;

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{PgPool, PgTransaction};

use crate::config::Database;

/// Creates the connection pool. Connections open on first use, so this succeeds while the
/// database is still starting.
///
/// # Errors
///
/// Returns an error if `DATABASE_URL` isn't a valid Postgres URL.
pub fn pool(config: &Database) -> Result<PgPool, sqlx::Error> {
    let options = PgConnectOptions::from_str(&config.url)?
        .username(&config.user)
        .password(config.password.expose());
    Ok(PgPoolOptions::new()
        .max_connections(config.pool_size)
        .connect_lazy_with(options))
}

/// Begins a read-only transaction in which every statement sees the same snapshot.
///
/// A paged listing runs a count query and a page query. Under Postgres's default isolation, READ
/// COMMITTED, each statement takes a fresh snapshot, so a write committed between them makes the
/// total disagree with the rows. REPEATABLE READ gives both statements one snapshot, and a
/// read-only transaction at that level never fails with a serialization error.
///
/// # Errors
///
/// Returns an error if no connection can be acquired or `BEGIN` fails.
pub async fn begin_read_snapshot(pool: &PgPool) -> Result<PgTransaction<'static>, sqlx::Error> {
    pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await
}
