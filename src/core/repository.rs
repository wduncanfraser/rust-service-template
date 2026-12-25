//! Error handling and helpers shared by every repository.
//!
//! Repositories take a `&mut PgConnection` (a pooled connection, or `&mut *tx` inside a
//! transaction), so the service decides the transaction boundary. Functions that lock rows take a
//! `&mut PgTransaction` instead: a row lock outside a transaction is released immediately.

use std::time::Duration;

use sqlx::PgTransaction;
use sqlx::postgres::PgQueryResult;

/// How long `SELECT ... FOR NO KEY UPDATE` waits for a row lock before failing with
/// [`RepositoryError::LockTimeout`].
pub const DEFAULT_LOCK_TIMEOUT: Duration = Duration::from_secs(5);

/// SQLSTATE `lock_not_available`, raised when `lock_timeout` elapses.
const LOCK_NOT_AVAILABLE: &str = "55P03";
/// SQLSTATE class 23: integrity constraint violations (foreign key, unique, not null, check).
const INTEGRITY_CONSTRAINT_CLASS: &str = "23";

/// A failed repository call.
#[derive(Debug, thiserror::Error)]
pub enum RepositoryError {
    /// The targeted row doesn't exist.
    #[error("record not found")]
    NotFound,
    /// The write violated a database constraint.
    #[error("constraint violation")]
    ConstraintViolation(#[source] sqlx::Error),
    /// The lock timeout elapsed waiting for a row lock.
    #[error("lock timeout")]
    LockTimeout(#[source] sqlx::Error),
    /// A statement meant to change at most one row changed more.
    #[error("expected at most one affected row, got {0}")]
    TooManyRows(u64),
    /// Any other database failure.
    #[error("query failed")]
    Database(#[source] sqlx::Error),
}

/// The result of a repository call.
pub type RepositoryResult<T> = Result<T, RepositoryError>;

impl From<sqlx::Error> for RepositoryError {
    fn from(error: sqlx::Error) -> Self {
        let code = match &error {
            sqlx::Error::RowNotFound => return Self::NotFound,
            sqlx::Error::Database(database_error) => database_error.code(),
            _ => None,
        };
        match code.as_deref() {
            Some(LOCK_NOT_AVAILABLE) => Self::LockTimeout(error),
            Some(code) if code.starts_with(INTEGRITY_CONSTRAINT_CLASS) => Self::ConstraintViolation(error),
            _ => Self::Database(error),
        }
    }
}

/// Checks the result of an `UPDATE` or `DELETE` that targets one row.
///
/// # Errors
///
/// Returns [`RepositoryError::NotFound`] if no row changed, and [`RepositoryError::TooManyRows`] if
/// more than one did.
pub fn expect_one(result: &PgQueryResult) -> RepositoryResult<()> {
    match result.rows_affected() {
        0 => Err(RepositoryError::NotFound),
        1 => Ok(()),
        rows => Err(RepositoryError::TooManyRows(rows)),
    }
}

/// Sets `lock_timeout` for the rest of the transaction.
///
/// # Errors
///
/// Returns an error if the statement fails.
pub async fn set_local_lock_timeout(tx: &mut PgTransaction<'_>, timeout: Duration) -> RepositoryResult<()> {
    // set_config(..., is_local => true) is SET LOCAL, but takes the value as a bind parameter.
    let millis = format!("{}ms", timeout.as_millis());
    // set_config returns the new value, which isn't needed.
    sqlx::query_scalar!("SELECT set_config('lock_timeout', $1, true)", millis)
        .fetch_one(&mut **tx)
        .await?;
    Ok(())
}

/// Converts a `count(*)` result to a row total. Postgres returns `bigint`, never negative.
pub(crate) fn total_rows(count: Option<i64>) -> u64 {
    count.and_then(|n| u64::try_from(n).ok()).unwrap_or(0)
}
