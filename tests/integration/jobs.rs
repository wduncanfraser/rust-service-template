//! The job queue against Postgres.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rust_service_template::core::jobs::{self, JobError, JobHandler, Kind, PurgeJobHandler, Worker};
use rust_service_template::telemetry::Metrics;
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::support::{Test, TestContext, jobs_config, tests};

pub fn tests() -> Vec<Test> {
    tests![
        started_workers_run_enqueued_jobs_until_stopped,
        failed_job_is_retried_later_and_deleted_once_it_succeeds,
        job_that_fails_its_kinds_max_attempts_times_is_dead,
        run_that_outlasts_its_kinds_timeout_fails_and_is_retried,
        job_is_reclaimed_once_its_lease_passes,
        concurrent_workers_never_claim_the_same_job,
        recurring_job_has_one_row_rescheduled_after_each_run,
        sampling_the_queue_reports_due_dead_and_lag_per_kind,
        purge_deletes_only_dead_and_orphaned_jobs_past_retention,
        purge_deletes_more_than_one_batch,
        purge_keeps_a_job_retried_while_it_waited,
        recurring_job_claimed_without_recording_a_run_never_dies,
    ]
}

const FLAKY: Kind = Kind::new("test.flaky");
const RECURRING: Kind = Kind::new("test.recurring");
const SLOW: Kind = Kind::new("test.slow").with_timeout(Duration::from_millis(100));

/// Fails each job's first `failures` runs (from its payload), then succeeds. Records each payload it runs.
#[derive(Debug)]
struct Flaky {
    kind: Kind,
    runs: Mutex<Vec<Value>>,
    attempts: Mutex<HashMap<String, u64>>,
}

impl Default for Flaky {
    fn default() -> Self {
        Self::of(FLAKY)
    }
}

impl Flaky {
    fn of(kind: Kind) -> Self {
        Self {
            kind,
            runs: Mutex::default(),
            attempts: Mutex::default(),
        }
    }

    fn runs(&self) -> Vec<Value> {
        self.runs.lock().expect("lock").clone()
    }
}

#[async_trait]
impl JobHandler for Flaky {
    fn kind(&self) -> Kind {
        self.kind
    }

    async fn handle(&self, payload: Value) -> Result<(), JobError> {
        self.runs.lock().expect("lock").push(payload.clone());
        let attempt = {
            let mut attempts = self.attempts.lock().expect("lock");
            let attempt = attempts.entry(payload.to_string()).or_default();
            *attempt += 1;
            *attempt
        };
        if attempt <= payload["failures"].as_u64().unwrap_or(0) {
            return Err("not yet".into());
        }
        Ok(())
    }
}

/// Runs for longer than its kind's timeout.
#[derive(Debug)]
struct Slow;

#[async_trait]
impl JobHandler for Slow {
    fn kind(&self) -> Kind {
        SLOW
    }

    async fn handle(&self, _: Value) -> Result<(), JobError> {
        tokio::time::sleep(Duration::from_secs(10)).await;
        Ok(())
    }
}

#[derive(Debug, Default)]
struct Recurring {
    runs: Mutex<u32>,
}

#[async_trait]
impl JobHandler for Recurring {
    fn kind(&self) -> Kind {
        RECURRING
    }

    fn interval(&self) -> Option<Duration> {
        Some(Duration::from_hours(1))
    }

    async fn handle(&self, _: Value) -> Result<(), JobError> {
        *self.runs.lock().expect("lock") += 1;
        Ok(())
    }
}

/// A recurring kind whose runs never finish, so none is recorded. It signals each start.
#[derive(Debug, Default)]
struct Hanging {
    started: Notify,
}

#[async_trait]
impl JobHandler for Hanging {
    fn kind(&self) -> Kind {
        RECURRING
    }

    fn interval(&self) -> Option<Duration> {
        Some(Duration::from_hours(1))
    }

    async fn handle(&self, _: Value) -> Result<(), JobError> {
        self.started.notify_one();
        std::future::pending().await
    }
}

fn worker(cx: &TestContext, workers: usize, handler: Arc<dyn JobHandler>) -> Worker {
    Worker::new(
        cx.pool.clone(),
        &jobs_config(workers),
        Metrics::prometheus_only().meter(),
        vec![handler],
    )
}

async fn enqueue_flaky(cx: &TestContext, failures: u32, n: u32) {
    enqueue(cx, FLAKY, json!({"failures": failures, "n": n})).await;
}

async fn enqueue(cx: &TestContext, kind: Kind, payload: Value) {
    let mut conn = cx.pool.acquire().await.expect("connection");
    jobs::enqueue(&mut conn, kind, payload).await.expect("enqueue");
}

async fn execute(cx: &TestContext, sql: &'static str) {
    sqlx::query(sql).execute(&cx.pool).await.expect(sql);
}

async fn make_due(cx: &TestContext) {
    execute(cx, "UPDATE job SET run_at = now() WHERE kind = 'test.flaky'").await;
}

async fn started_workers_run_enqueued_jobs_until_stopped(cx: TestContext) {
    let handler = Arc::new(Flaky::default());
    let metrics = Metrics::prometheus_only();
    let running = Worker::new(cx.pool.clone(), &jobs_config(2), metrics.meter(), vec![handler.clone()]).start();
    for n in 0..3 {
        enqueue_flaky(&cx, 0, n).await;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while cx.job_count(FLAKY).await > 0 {
        assert!(tokio::time::Instant::now() < deadline, "jobs still queued");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    running.stop(Duration::from_secs(5)).await;
    assert_eq!(handler.runs().len(), 3);
    let rendered = metrics.render().expect("prometheus");
    assert!(
        rendered.lines().any(|line| line.starts_with("jobs_runs_total{")
            && line.contains(r#"kind="test.flaky""#)
            && line.contains(r#"outcome="success""#)
            && line.ends_with(" 3")),
        "{rendered}"
    );
}

async fn failed_job_is_retried_later_and_deleted_once_it_succeeds(cx: TestContext) {
    let worker = worker(&cx, 0, Arc::new(Flaky::default()));
    enqueue_flaky(&cx, 1, 0).await;

    assert_eq!(worker.run_due(10).await, 2, "the job and the first purge");
    let (attempts, last_error, leased): (i32, Option<String>, bool) =
        sqlx::query_as("SELECT attempts, last_error, locked_until IS NOT NULL FROM job WHERE kind = 'test.flaky'")
            .fetch_one(&cx.pool)
            .await
            .expect("job");
    assert_eq!((attempts, last_error.as_deref(), leased), (1, Some("not yet"), false));
    assert_eq!(worker.run_due(10).await, 0, "not due until its backoff passes");

    make_due(&cx).await;
    assert_eq!(worker.run_due(10).await, 1);
    assert_eq!(cx.job_count(FLAKY).await, 0);
}

async fn job_that_fails_its_kinds_max_attempts_times_is_dead(cx: TestContext) {
    let kind = FLAKY.with_max_attempts(2);
    let worker = worker(&cx, 0, Arc::new(Flaky::of(kind)));
    enqueue(&cx, kind, json!({"failures": 1_000_000})).await;
    let max_attempts: i32 = sqlx::query_scalar("SELECT max_attempts FROM job")
        .fetch_one(&cx.pool)
        .await
        .expect("job");
    assert_eq!(max_attempts, 2, "set from the kind at enqueue");

    worker.run_due(10).await;
    make_due(&cx).await;
    assert_eq!(worker.run_due(10).await, 1);
    make_due(&cx).await;
    assert_eq!(worker.run_due(10).await, 0, "dead: never claimed again");

    let attempts: i32 = sqlx::query_scalar("SELECT attempts FROM job WHERE kind = 'test.flaky'")
        .fetch_one(&cx.pool)
        .await
        .expect("kept for inspection");
    assert_eq!(attempts, 2);
}

async fn run_that_outlasts_its_kinds_timeout_fails_and_is_retried(cx: TestContext) {
    let worker = worker(&cx, 0, Arc::new(Slow));
    worker.run_due(10).await; // Registers and runs the purge first.
    enqueue(&cx, SLOW, json!({})).await;

    assert_eq!(worker.run_due(10).await, 1);
    let (attempts, last_error): (i32, Option<String>) =
        sqlx::query_as("SELECT attempts, last_error FROM job WHERE kind = 'test.slow'")
            .fetch_one(&cx.pool)
            .await
            .expect("job");
    assert_eq!((attempts, last_error.as_deref()), (1, Some("timed out after 100ms")));
}

async fn job_is_reclaimed_once_its_lease_passes(cx: TestContext) {
    let handler = Arc::new(Flaky::default());
    let worker = worker(&cx, 0, handler.clone());
    worker.run_due(10).await; // Registers and runs the purge, so later counts are the test's job only.
    enqueue_flaky(&cx, 0, 0).await;
    execute(
        &cx,
        "UPDATE job SET locked_until = now() + interval '1 minute' WHERE kind = 'test.flaky'",
    )
    .await;

    assert_eq!(worker.run_due(10).await, 0);

    execute(
        &cx,
        "UPDATE job SET locked_until = now() - interval '1 second' WHERE kind = 'test.flaky'",
    )
    .await;
    assert_eq!(worker.run_due(10).await, 1);
    assert_eq!(handler.runs().len(), 1);
    assert_eq!(cx.job_count(FLAKY).await, 0);
}

async fn concurrent_workers_never_claim_the_same_job(cx: TestContext) {
    let handler = Arc::new(Flaky::default());
    let (first, second) = (worker(&cx, 0, handler.clone()), worker(&cx, 0, handler.clone()));
    for n in 0..20 {
        enqueue_flaky(&cx, 0, n).await;
    }

    tokio::join!(first.run_due(20), second.run_due(20));

    let runs = handler.runs();
    let distinct: HashSet<String> = runs.iter().map(Value::to_string).collect();
    assert_eq!((runs.len(), distinct.len()), (20, 20), "each job ran once");
    assert_eq!(cx.job_count(FLAKY).await, 0);
}

async fn recurring_job_has_one_row_rescheduled_after_each_run(cx: TestContext) {
    let handler = Arc::new(Recurring::default());

    worker(&cx, 0, handler.clone()).run_due(10).await;
    worker(&cx, 0, handler.clone()).run_due(10).await;

    assert_eq!(
        *handler.runs.lock().expect("lock"),
        1,
        "registering again changes nothing, and it isn't due"
    );
    let (unique_key, attempts, leased, later): (Option<String>, i32, bool, bool) = sqlx::query_as(
        "SELECT unique_key, attempts, locked_until IS NOT NULL, run_at > now() FROM job WHERE kind = 'test.recurring'",
    )
    .fetch_one(&cx.pool)
    .await
    .expect("one row");
    assert_eq!(
        (unique_key.as_deref(), attempts, leased, later),
        (Some(RECURRING.name), 0, false, true)
    );
}

async fn sampling_the_queue_reports_due_dead_and_lag_per_kind(cx: TestContext) {
    for (kind, run_at, attempts, locked_until) in [
        (FLAKY.name, "now() - interval '10 minutes'", 0, "NULL"), // due, and the oldest
        (FLAKY.name, "now() - interval '1 minute'", 0, "NULL"),   // due
        (FLAKY.name, "now() + interval '1 hour'", 0, "NULL"),     // not due yet
        (
            FLAKY.name,
            "now() - interval '1 hour'",
            0,
            "now() + interval '1 minute'",
        ), // running
        (FLAKY.name, "now() - interval '1 day'", 20, "NULL"),     // dead
        ("test.removed", "now()", 20, "NULL"),                    // dead, of a kind no handler runs
    ] {
        let sql =
            format!("INSERT INTO job (kind, run_at, attempts, locked_until) VALUES ($1, {run_at}, $2, {locked_until})");
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(kind)
            .bind(attempts)
            .execute(&cx.pool)
            .await
            .expect("insert");
    }

    let metrics = Metrics::prometheus_only();
    let handlers: Vec<Arc<dyn JobHandler>> = vec![Arc::new(Flaky::default()), Arc::new(Recurring::default())];
    let worker = Worker::new(cx.pool.clone(), &jobs_config(0), metrics.meter(), handlers);
    worker.sample_queue().await;

    let rendered = metrics.render().expect("prometheus");
    let value = |name: &str, kind: &str| -> f64 {
        rendered
            .lines()
            .find(|line| line.starts_with(&format!("{name}{{")) && line.contains(&format!(r#"kind="{kind}""#)))
            .and_then(|line| line.rsplit(' ').next())
            .and_then(|value| value.parse().ok())
            .unwrap_or_else(|| panic!("no {name} for {kind} in:\n{rendered}"))
    };
    assert_eq!(value("jobs_due", FLAKY.name), 2.0);
    assert_eq!(value("jobs_dead", FLAKY.name), 1.0);
    let lag = value("jobs_lag_seconds", FLAKY.name);
    assert!((600.0..660.0).contains(&lag), "{lag}");
    assert_eq!(value("jobs_dead", "test.removed"), 1.0);
    assert_eq!(value("jobs_due", RECURRING.name), 0.0);
    assert_eq!(value("jobs_lag_seconds", RECURRING.name), 0.0);
}

async fn purge_deletes_only_dead_and_orphaned_jobs_past_retention(cx: TestContext) {
    for (kind, dead, stale) in [
        (FLAKY.name, true, true), // purged
        (FLAKY.name, true, false),
        ("test.removed", false, true), // purged: no handler runs it
        ("test.removed", false, false),
        (FLAKY.name, false, true), // live, and its kind is registered
    ] {
        sqlx::query(
            "INSERT INTO job (kind, payload, attempts, updated_at)
             VALUES ($1, $2, CASE WHEN $3 THEN 20 ELSE 0 END,
                     CASE WHEN $4 THEN now() - interval '2 days' ELSE now() END)",
        )
        .bind(kind)
        .bind(json!({"dead": dead, "stale": stale}))
        .bind(dead)
        .bind(stale)
        .execute(&cx.pool)
        .await
        .expect("insert");
    }

    let kinds = vec![FLAKY.name.to_owned(), jobs::PURGE_KIND.name.to_owned()];
    let purge = PurgeJobHandler::new(cx.pool.clone(), Duration::from_hours(24), kinds);
    purge.handle(Value::Null).await.expect("purge");

    let mut left: Vec<(String, bool, bool)> = sqlx::query_as(
        "SELECT kind, attempts >= max_attempts, updated_at < now() - interval '1 day' FROM job ORDER BY kind",
    )
    .fetch_all(&cx.pool)
    .await
    .expect("jobs");
    left.sort();
    assert_eq!(
        left,
        [
            (FLAKY.name.to_owned(), false, true),
            (FLAKY.name.to_owned(), true, false),
            ("test.removed".to_owned(), false, false),
        ]
    );
}

async fn purge_deletes_more_than_one_batch(cx: TestContext) {
    // 2,500 dead jobs past retention: more than two batches.
    sqlx::query(
        "INSERT INTO job (kind, payload, attempts, updated_at)
         SELECT $1, '{}'::jsonb, 20, now() - interval '2 days' FROM generate_series(1, 2500)",
    )
    .bind(FLAKY.name)
    .execute(&cx.pool)
    .await
    .expect("insert dead");
    // A live job, which stays.
    sqlx::query("INSERT INTO job (kind, payload, updated_at) VALUES ($1, '{}'::jsonb, now() - interval '2 days')")
        .bind(FLAKY.name)
        .execute(&cx.pool)
        .await
        .expect("insert live");

    let kinds = vec![FLAKY.name.to_owned(), jobs::PURGE_KIND.name.to_owned()];
    let purge = PurgeJobHandler::new(cx.pool.clone(), Duration::from_hours(24), kinds);
    purge.handle(Value::Null).await.expect("purge");

    let left: Vec<i32> = sqlx::query_scalar("SELECT attempts FROM job")
        .fetch_all(&cx.pool)
        .await
        .expect("jobs");
    assert_eq!(left, [0]);
}

/// The purge's batch is chosen before it waits on a row's lock. A dead job retried by hand meanwhile stays.
async fn purge_keeps_a_job_retried_while_it_waited(cx: TestContext) {
    let id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO job (kind, payload, attempts, updated_at)
         VALUES ($1, '{}'::jsonb, 20, now() - interval '2 days') RETURNING id",
    )
    .bind(FLAKY.name)
    .fetch_one(&cx.pool)
    .await
    .expect("insert dead");

    let mut retry = cx.pool.begin().await.expect("begin");
    sqlx::query("UPDATE job SET attempts = 0, run_at = now(), updated_at = now() WHERE id = $1")
        .bind(id)
        .execute(&mut *retry)
        .await
        .expect("retry");
    let kinds = vec![FLAKY.name.to_owned(), jobs::PURGE_KIND.name.to_owned()];
    let purge = PurgeJobHandler::new(cx.pool.clone(), Duration::from_hours(24), kinds);
    let purging = tokio::spawn(async move { purge.handle(Value::Null).await });
    cx.wait_until_blocked("DELETE FROM job").await;
    retry.commit().await.expect("commit");
    purging.await.expect("purge task").expect("purge");

    assert_eq!(cx.job_count(FLAKY).await, 1, "the retried job stays");
}

/// A recurring job's runs aren't counted as attempts, so claims whose runs are never recorded (a killed pod, say)
/// don't kill it.
async fn recurring_job_claimed_without_recording_a_run_never_dies(cx: TestContext) {
    let handler = Arc::new(Hanging::default());
    let worker = worker(&cx, 0, handler.clone());
    for claim in 1..=25 {
        execute(
            &cx,
            "UPDATE job SET run_at = now(), locked_until = NULL WHERE kind = 'test.recurring'",
        )
        .await;
        // Claims and starts the run, then drops it: nothing is recorded.
        tokio::select! {
            _ = worker.run_due(10) => panic!("claim {claim}: the run finished"),
            () = handler.started.notified() => {}
            () = tokio::time::sleep(Duration::from_secs(10)) => panic!("claim {claim}: not claimed"),
        }
    }

    let attempts: i32 = sqlx::query_scalar("SELECT attempts FROM job WHERE kind = 'test.recurring'")
        .fetch_one(&cx.pool)
        .await
        .expect("one row");
    assert_eq!(attempts, 0);
}
