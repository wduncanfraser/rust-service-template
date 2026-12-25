//! `idempotency_key` queries. See [`crate::core::repository`] for the connection conventions. Times are the
//! database's (`now()`), so replicas with skewed clocks agree on which keys have expired.

use std::time::Duration;

use sqlx::PgConnection;

use super::{Key, Response, StoredKey};
use crate::core::repository::{RepositoryError, RepositoryResult};

/// The most keys one purge statement deletes. A purge repeats it until fewer are left, so a large backlog never makes
/// one statement long enough to hit `statement_timeout`.
pub(super) const PURGE_BATCH: i64 = 1000;

/// Inserts `key`'s row, or takes over a row of the same key older than `ttl`. Run it in the create's transaction: the
/// row is then locked until that ends, and a concurrent request with the same key waits here for it.
///
/// Returns true if this request owns the key now, false if a live row has it.
///
/// # Errors
///
/// Returns an error if the query fails.
#[tracing::instrument(
    name = "INSERT idempotency_key",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "INSERT", db.collection.name = "idempotency_key")
)]
pub(super) async fn claim(conn: &mut PgConnection, key: &Key, ttl: Duration) -> RepositoryResult<bool> {
    let result = sqlx::query!(
        "INSERT INTO idempotency_key (user_id, key, fingerprint) VALUES ($1, $2, $3)
         ON CONFLICT (user_id, key) DO UPDATE
         SET fingerprint = excluded.fingerprint, response_status = NULL, response_body = NULL, created_at = now()
         WHERE idempotency_key.created_at <= now() - make_interval(secs => $4::float8)",
        key.user_id,
        key.key,
        key.fingerprint,
        ttl.as_secs_f64(),
    )
    .execute(conn)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// `key`'s live row, as committed by the request that owns it.
///
/// # Errors
///
/// Returns [`RepositoryError::NotFound`] if there's no such row, or an error if the query fails.
#[tracing::instrument(
    name = "SELECT idempotency_key",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "SELECT", db.collection.name = "idempotency_key")
)]
pub(super) async fn get(conn: &mut PgConnection, key: &Key) -> RepositoryResult<StoredKey> {
    let row = sqlx::query!(
        "SELECT fingerprint, response_status, response_body FROM idempotency_key WHERE user_id = $1 AND key = $2",
        key.user_id,
        key.key,
    )
    .fetch_optional(conn)
    .await?
    .ok_or(RepositoryError::NotFound)?;
    let response = match (row.response_status, row.response_body) {
        (Some(status), Some(body)) => Some(Response {
            status: u16::try_from(status).map_err(|e| sqlx::Error::Decode(Box::new(e)))?,
            body,
        }),
        _ => None,
    };
    Ok(StoredKey {
        fingerprint: row.fingerprint,
        response,
    })
}

/// Stores the response a retry of `key` replays. Run it in the transaction that claimed it.
///
/// # Errors
///
/// Returns an error if the query fails.
#[tracing::instrument(
    name = "UPDATE idempotency_key",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "UPDATE", db.collection.name = "idempotency_key")
)]
pub(super) async fn complete(conn: &mut PgConnection, key: &Key, response: &Response) -> RepositoryResult<()> {
    sqlx::query!(
        "UPDATE idempotency_key SET response_status = $3, response_body = $4 WHERE user_id = $1 AND key = $2",
        key.user_id,
        key.key,
        i32::from(response.status),
        response.body,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Deletes up to [`PURGE_BATCH`] keys older than `ttl`: they're expired, and a new request with one of them would take
/// it over anyway.
///
/// Returns the number deleted: fewer than a batch means none are left.
///
/// # Errors
///
/// Returns an error if the query fails.
#[tracing::instrument(
    name = "DELETE idempotency_key",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "DELETE", db.collection.name = "idempotency_key")
)]
pub(super) async fn purge_expired(conn: &mut PgConnection, ttl: Duration) -> RepositoryResult<u64> {
    let result = sqlx::query!(
        "DELETE FROM idempotency_key
             WHERE (user_id, key) IN (
                 SELECT user_id, key FROM idempotency_key
                  WHERE created_at <= now() - make_interval(secs => $1::float8)
                  LIMIT $2
             )
               -- Repeated, so the recheck after waiting on a row's lock applies it to the row as it is now: a key a
               -- request has just taken over (a new created_at) stays.
               AND created_at <= now() - make_interval(secs => $1::float8)",
        ttl.as_secs_f64(),
        PURGE_BATCH,
    )
    .execute(conn)
    .await?;
    Ok(result.rows_affected())
}
