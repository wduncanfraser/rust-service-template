//! A Postgres job queue: jobs are rows in the `job` table, enqueued in the caller's transaction and run by
//! [`Worker`]s in the service after commit.
//!
//! A job runs at least once: a worker that stops mid-run leaves it to be reclaimed once its lease passes, so handlers
//! must be idempotent. A failed job is retried with [`backoff`] until `max_attempts`, then kept as dead. A recurring
//! job has one row, rescheduled after each run, so it runs once across all replicas. Times are the database's
//! (`now()`), so replicas with skewed clocks agree on what's due.

mod purge;
mod worker;

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use sqlx::PgConnection;

pub use purge::{PURGE_KIND, PurgeJobHandler};
pub use worker::{RunningWorkers, Worker};

/// How many times a job is run before it's left dead, unless its [`Kind`] says otherwise.
pub const DEFAULT_MAX_ATTEMPTS: i32 = 20;
/// How long a handler may run, unless its [`Kind`] says otherwise.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_mins(4);

const MAX_BACKOFF: Duration = Duration::from_hours(1);
/// 2^12 s is past [`MAX_BACKOFF`].
const MAX_BACKOFF_EXPONENT: u32 = 12;
const MIN_JITTER: f64 = 0.5;

/// A kind of job, and how its jobs run: each is tried at most `max_attempts` times (stored in the job's row at
/// enqueue), each run for at most `timeout`. Give a kind more attempts when it must outlast a longer outage: with the
/// one-hour backoff cap, 20 attempts span about 5–9 hours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kind {
    /// Identifies the kind, such as `authorization.delete_tuples`. It's stored in each job's row.
    pub name: &'static str,
    pub max_attempts: i32,
    pub timeout: Duration,
}

impl Kind {
    /// A kind with [`DEFAULT_MAX_ATTEMPTS`] and [`DEFAULT_TIMEOUT`].
    #[must_use]
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// This kind, tried at most `max_attempts` times (at least once).
    #[must_use]
    pub const fn with_max_attempts(self, max_attempts: i32) -> Self {
        Self {
            max_attempts: if max_attempts < 1 { 1 } else { max_attempts },
            ..self
        }
    }

    /// This kind, each run limited to `timeout`.
    #[must_use]
    pub const fn with_timeout(self, timeout: Duration) -> Self {
        Self { timeout, ..self }
    }
}

/// Why a job failed. It's retried later.
pub type JobError = Box<dyn std::error::Error + Send + Sync>;

/// Runs one kind of job. [`JobHandler::handle`] must be idempotent: a job can run more than once.
#[async_trait]
pub trait JobHandler: Send + Sync + fmt::Debug {
    /// The job kind this handles.
    fn kind(&self) -> Kind;

    /// How often a recurring kind runs, or `None` for a kind that's enqueued. A recurring kind has one row, created
    /// at startup, which a worker reschedules after each run, failed or not: it never dies.
    fn interval(&self) -> Option<Duration> {
        None
    }

    /// Runs the job.
    ///
    /// # Errors
    ///
    /// Any error retries the job later.
    async fn handle(&self, payload: serde_json::Value) -> Result<(), JobError>;
}

/// Adds a job of `kind` with `payload`. Pass the caller's transaction (`&mut *tx`): the job then exists only if that
/// transaction commits.
///
/// # Errors
///
/// Fails if the insert fails.
pub async fn enqueue(conn: &mut PgConnection, kind: Kind, payload: serde_json::Value) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO job (kind, payload, max_attempts) VALUES ($1, $2, $3)",
        kind.name,
        payload,
        kind.max_attempts,
    )
    .execute(conn)
    .await
    .map(drop)
}

/// The delay before retrying a job that has failed `attempts` times: 2^attempts seconds, at most an hour, scaled by
/// a random 50–100% (`random` is in `[0, 1)`) so jobs that failed together don't retry together.
#[must_use]
pub fn backoff(attempts: u32, random: f64) -> Duration {
    let exponential = Duration::from_secs(1 << attempts.min(MAX_BACKOFF_EXPONENT)).min(MAX_BACKOFF);
    exponential.mul_f64(MIN_JITTER + random * (1.0 - MIN_JITTER))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_per_attempt_with_jitter() {
        assert_eq!(backoff(1, 1.0), Duration::from_secs(2));
        assert_eq!(backoff(1, 0.0), Duration::from_secs(1));
        assert_eq!(backoff(3, 1.0), Duration::from_secs(8));
    }

    #[test]
    fn backoff_is_at_most_an_hour() {
        assert_eq!(backoff(12, 1.0), MAX_BACKOFF);
        assert_eq!(backoff(100, 1.0), MAX_BACKOFF);
        assert_eq!(backoff(100, 0.0), MAX_BACKOFF / 2);
    }
}
