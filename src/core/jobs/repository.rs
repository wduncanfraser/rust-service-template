//! `job` queries, for this module only: services enqueue through [`super::enqueue`]. See [`crate::core::repository`]
//! for the connection conventions. Times are the database's (`now()`), so replicas with skewed clocks agree on what's
//! due and whose lease has passed.

use std::time::Duration;

use sqlx::PgConnection;

use super::{ClaimedJob, Kind, KindStats};
use crate::core::repository::RepositoryResult;

/// The most rows one purge statement deletes. A purge repeats it until fewer are left, so a large backlog never makes
/// one statement long enough to hit `statement_timeout`.
pub(super) const PURGE_BATCH: i64 = 1000;

/// Inserts a job of `kind` with `payload`.
#[tracing::instrument(
    name = "INSERT job",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "INSERT", db.collection.name = "job")
)]
pub(super) async fn enqueue(conn: &mut PgConnection, kind: Kind, payload: serde_json::Value) -> RepositoryResult<()> {
    sqlx::query!(
        "INSERT INTO job (kind, payload, max_attempts) VALUES ($1, $2, $3)",
        kind.name,
        payload,
        kind.max_attempts,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Creates the row of a recurring `kind`, due now, unless it exists.
#[tracing::instrument(
    name = "INSERT job",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "INSERT", db.collection.name = "job")
)]
pub(super) async fn register(conn: &mut PgConnection, kind: Kind) -> RepositoryResult<()> {
    sqlx::query!(
        "INSERT INTO job (kind, unique_key, max_attempts) VALUES ($1, $1, $2)
                 ON CONFLICT (unique_key) DO NOTHING",
        kind.name,
        kind.max_attempts,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Claims up to `limit` due jobs of `kinds`, leasing each for `lease`. Rows another worker is claiming are skipped, not
/// waited for.
#[tracing::instrument(
    name = "UPDATE job",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "UPDATE", db.collection.name = "job")
)]
pub(super) async fn claim(
    conn: &mut PgConnection,
    kinds: &[String],
    limit: u16,
    lease: Duration,
) -> RepositoryResult<Vec<ClaimedJob>> {
    let jobs = sqlx::query_as!(
        ClaimedJob,
        "UPDATE job
             SET locked_until = now() + make_interval(secs => $1::float8),
                 -- A recurring row (it has a unique_key) isn't counted: it's rescheduled after every run, so it never
                 -- reaches max_attempts and dies, even if runs are never recorded (a killed pod, a failed write).
                 attempts = CASE WHEN unique_key IS NULL THEN attempts + 1 ELSE attempts END
             WHERE id IN (
                 SELECT j.id FROM job j
                 WHERE j.kind = ANY($2::text[])
                   AND j.run_at <= now()
                   AND j.attempts < j.max_attempts
                   AND (j.locked_until IS NULL OR j.locked_until < now())
                 ORDER BY j.run_at
                 LIMIT $3
                 FOR UPDATE SKIP LOCKED
             )
             RETURNING id, kind, payload, attempts, max_attempts, locked_until",
        lease.as_secs_f64(),
        kinds,
        i64::from(limit),
    )
    .fetch_all(conn)
    .await?;
    Ok(jobs)
}

/// Deletes a job that succeeded, unless another worker has since reclaimed it.
#[tracing::instrument(
    name = "DELETE job",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "DELETE", db.collection.name = "job")
)]
pub(super) async fn delete(conn: &mut PgConnection, job: &ClaimedJob) -> RepositoryResult<()> {
    sqlx::query!(
        "DELETE FROM job WHERE id = $1 AND locked_until = $2",
        job.id,
        job.locked_until,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Makes a job due again after `delay`, recording `last_error` (`None` clears it), unless another worker has since
/// reclaimed it. `reset_attempts` is for a recurring job, which starts each run afresh.
#[tracing::instrument(
    name = "UPDATE job",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "UPDATE", db.collection.name = "job")
)]
pub(super) async fn reschedule(
    conn: &mut PgConnection,
    job: &ClaimedJob,
    delay: Duration,
    last_error: Option<&str>,
    reset_attempts: bool,
) -> RepositoryResult<()> {
    sqlx::query!(
        "UPDATE job
             SET run_at = now() + make_interval(secs => $1::float8),
                 locked_until = NULL,
                 last_error = $2,
                 attempts = CASE WHEN $3 THEN 0 ELSE attempts END
             WHERE id = $4 AND locked_until = $5",
        delay.as_secs_f64(),
        last_error,
        reset_attempts,
        job.id,
        job.locked_until,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// The queue's state per kind that has rows: one grouped scan of the table.
#[tracing::instrument(
    name = "SELECT job",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "SELECT", db.collection.name = "job")
)]
pub(super) async fn stats(conn: &mut PgConnection) -> RepositoryResult<Vec<KindStats>> {
    let stats = sqlx::query_as!(
        KindStats,
        r#"SELECT
                   kind,
                   count(*) FILTER (WHERE attempts < max_attempts AND run_at <= now()
                       AND (locked_until IS NULL OR locked_until < now())) AS "due!",
                   count(*) FILTER (WHERE attempts >= max_attempts) AS "dead!",
                   coalesce(extract(epoch FROM now() - min(run_at) FILTER (WHERE attempts < max_attempts
                       AND run_at <= now() AND (locked_until IS NULL OR locked_until < now()))), 0)::float8
                       AS "lag_seconds!"
               FROM job
               GROUP BY kind"#,
    )
    .fetch_all(conn)
    .await?;
    Ok(stats)
}

/// Deletes up to [`PURGE_BATCH`] jobs untouched for `older_than` that are dead, or whose kind isn't one of
/// `registered_kinds`.
///
/// Returns the number deleted: fewer than a batch means none are left.
#[tracing::instrument(
    name = "DELETE job",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "DELETE", db.collection.name = "job")
)]
pub(super) async fn purge(
    conn: &mut PgConnection,
    registered_kinds: &[String],
    older_than: Duration,
) -> RepositoryResult<u64> {
    let purged = sqlx::query!(
        "DELETE FROM job
             WHERE id IN (
                 SELECT id FROM job
                  WHERE updated_at < now() - make_interval(secs => $1::float8)
                    AND (attempts >= max_attempts OR kind <> ALL($2::text[]))
                  LIMIT $3
             )
               -- Repeated, so the recheck after waiting on a row's lock applies them to the row as it is now: a dead
               -- job retried by hand in the meantime stays.
               AND updated_at < now() - make_interval(secs => $1::float8)
               AND (attempts >= max_attempts OR kind <> ALL($2::text[]))",
        older_than.as_secs_f64(),
        registered_kinds,
        PURGE_BATCH,
    )
    .execute(conn)
    .await?
    .rows_affected();
    Ok(purged)
}
