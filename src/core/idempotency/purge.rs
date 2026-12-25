//! The recurring job that deletes expired idempotency keys.

use std::time::Duration;

use async_trait::async_trait;
use sqlx::PgPool;

use super::repository;
use crate::core::jobs::{JobError, JobHandler, Kind};

/// The kind of [`PurgeJobHandler`].
pub const PURGE_KIND: Kind = Kind::new("idempotency.purge_expired");

/// Hourly deletes idempotency keys older than the TTL (`IDEMPOTENCY_TTL`). An expired key is already treated as new,
/// so this only keeps the table small.
#[derive(Debug)]
pub struct PurgeJobHandler {
    pool: PgPool,
    ttl: Duration,
}

impl PurgeJobHandler {
    /// A purge of keys older than `ttl`.
    #[must_use]
    pub const fn new(pool: PgPool, ttl: Duration) -> Self {
        Self { pool, ttl }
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
        // One batch per statement, each committed on its own: if the job's timeout stops the loop, the batches
        // already deleted stay deleted, and the next run carries on.
        let mut purged = 0;
        loop {
            let mut conn = self.pool.acquire().await?;
            let batch = repository::purge_expired(&mut conn, self.ttl).await?;
            purged += batch;
            if batch < repository::PURGE_BATCH.unsigned_abs() {
                break;
            }
        }
        if purged > 0 {
            tracing::info!(count = purged, "purged expired idempotency keys");
        }
        Ok(())
    }
}
