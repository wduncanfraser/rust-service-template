//! The recurring job that deletes dead and orphaned jobs.

use std::time::Duration;

use async_trait::async_trait;
use sqlx::PgPool;

use super::{JobError, JobHandler, Kind};

/// The kind of [`PurgeJobHandler`].
pub const PURGE_KIND: Kind = Kind::new("jobs.purge_dead");

/// Hourly deletes jobs untouched for the retention period (`JOBS_RETENTION`) that are dead, or of a kind no handler here runs: a schedule
/// removed from code, or an enqueued kind no version handles any more. The wait keeps a rolling deploy or a
/// rollback from losing jobs the other version still runs. [`super::Worker::new`] adds it.
#[derive(Debug)]
pub struct PurgeJobHandler {
    pool: PgPool,
    retention: Duration,
    kinds: Vec<String>,
}

impl PurgeJobHandler {
    /// A purge of jobs untouched for `retention` that treats every kind but `kinds` as orphaned.
    #[must_use]
    pub fn new(pool: PgPool, retention: Duration, kinds: Vec<String>) -> Self {
        Self { pool, retention, kinds }
    }
}

#[async_trait]
impl JobHandler for PurgeJobHandler {
    fn kind(&self) -> Kind {
        PURGE_KIND
    }

    fn interval(&self) -> Option<Duration> {
        Some(Duration::from_hours(1))
    }

    async fn handle(&self, _payload: serde_json::Value) -> Result<(), JobError> {
        let purged = sqlx::query!(
            "DELETE FROM job
             WHERE updated_at < now() - make_interval(secs => $1::float8)
               AND (attempts >= max_attempts OR kind <> ALL($2::text[]))",
            self.retention.as_secs_f64(),
            &self.kinds,
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        if purged > 0 {
            tracing::info!(count = purged, "purged dead or orphaned jobs");
        }
        Ok(())
    }
}
