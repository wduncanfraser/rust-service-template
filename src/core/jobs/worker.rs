//! Claims due jobs and runs them.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use opentelemetry::KeyValue;
use opentelemetry::metrics::{AsyncInstrument, Counter, Meter, ObservableGauge};
use sqlx::PgPool;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tracing::Instrument as _;
use uuid::Uuid;

use super::{DEFAULT_TIMEOUT, JobError, JobHandler, PurgeJobHandler, backoff};
use crate::config;
use crate::core::error::ErrorChain;

/// How much longer a claimed job's lease is than the longest handler timeout, so a job is never run twice at once: a
/// run times out before another worker can reclaim it.
const LEASE_MARGIN: Duration = Duration::from_mins(1);

/// How often the started worker samples the queue into the gauges.
const QUEUE_SAMPLE_INTERVAL: Duration = Duration::from_secs(15);

/// Runs due jobs with the handlers for their kinds. Cloning shares it.
///
/// While it runs, it samples the queue every 15 seconds into gauges per kind: `jobs.due` (due and unclaimed),
/// `jobs.dead`, and `jobs.lag` (seconds the oldest due job has waited past its `run_at`). The queue is shared, so
/// every replica running workers reports the same values: aggregate with `max`, not `sum`.
#[derive(Debug, Clone)]
pub struct Worker {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    pool: PgPool,
    handlers: HashMap<&'static str, Arc<dyn JobHandler>>,
    kinds: Vec<String>,
    workers: usize,
    poll_interval: Duration,
    lease: Duration,
    runs: Counter<u64>,
    registered: AtomicBool,
    /// The last queue sample, which the gauges report.
    stats: Arc<Mutex<Vec<KindStats>>>,
    /// Kept so the gauges' callbacks stay registered.
    _gauges: (ObservableGauge<u64>, ObservableGauge<u64>, ObservableGauge<f64>),
}

/// The queue's state for one kind.
#[derive(Debug, Clone, Default)]
struct KindStats {
    kind: String,
    /// Jobs due and waiting for a worker.
    due: i64,
    dead: i64,
    /// How long the oldest due job has waited past its `run_at`; 0 when none is due.
    lag_seconds: f64,
}

/// A claimed job.
#[derive(Debug)]
struct Claimed {
    id: Uuid,
    kind: String,
    payload: serde_json::Value,
    attempts: i32,
    max_attempts: i32,
    /// The lease: the worker records the outcome only while the row still carries it.
    locked_until: Option<DateTime<Utc>>,
}

/// What a run came to, as the `outcome` of `jobs.runs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Success,
    Retry,
    Dead,
}

impl Outcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Retry => "retry",
            Self::Dead => "dead",
        }
    }
}

impl Worker {
    /// A worker that runs `config.workers` jobs at once (see [`Worker::start`]) with `handlers`, one per kind, and
    /// [`PurgeJobHandler`], which treats every other kind as orphaned.
    ///
    /// A claim leases a job for the longest handler timeout plus a minute; a job whose worker stopped is reclaimed
    /// once that passes.
    #[must_use]
    pub fn new(pool: PgPool, config: &config::Jobs, meter: &Meter, handlers: Vec<Arc<dyn JobHandler>>) -> Self {
        let mut kinds: Vec<String> = handlers.iter().map(|h| h.kind().name.to_owned()).collect();
        kinds.push(super::PURGE_KIND.name.to_owned());
        let purge: Arc<dyn JobHandler> = Arc::new(PurgeJobHandler::new(pool.clone(), config.retention, kinds.clone()));
        let handlers: HashMap<_, _> = handlers
            .into_iter()
            .chain([purge])
            .map(|h| (h.kind().name, h))
            .collect();
        let lease = handlers
            .values()
            .map(|h| h.kind().timeout)
            .fold(DEFAULT_TIMEOUT, Duration::max)
            + LEASE_MARGIN;
        let runs = meter
            .u64_counter("jobs.runs")
            .with_description("Job runs, by kind and outcome (success, retry or dead).")
            .build();
        let stats = Arc::new(Mutex::new(Vec::new()));
        let gauges = queue_gauges(meter, &stats);
        Self {
            inner: Arc::new(Inner {
                pool,
                handlers,
                kinds,
                workers: config.workers,
                poll_interval: config.poll_interval,
                lease,
                runs,
                registered: AtomicBool::new(false),
                stats,
                _gauges: gauges,
            }),
        }
    }

    /// Starts the worker loops. Each claims and runs one job at a time, and looks again after the poll interval
    /// (`JOBS_POLL_INTERVAL`) when none is due.
    #[must_use]
    pub fn start(&self) -> RunningWorkers {
        let (stop, stopped) = watch::channel(false);
        let mut tasks = JoinSet::new();
        if self.inner.workers > 0 {
            let worker = self.clone();
            let mut stopped = stopped.clone();
            tasks.spawn(async move {
                while !*stopped.borrow() {
                    worker.sample_queue().await;
                    tokio::select! {
                        _ = stopped.changed() => {}
                        () = tokio::time::sleep(QUEUE_SAMPLE_INTERVAL) => {}
                    }
                }
            });
        }
        for _ in 0..self.inner.workers {
            let worker = self.clone();
            let mut stopped = stopped.clone();
            tasks.spawn(async move {
                while !*stopped.borrow() {
                    if worker.run_due(1).await > 0 {
                        continue;
                    }
                    tokio::select! {
                        _ = stopped.changed() => {}
                        () = tokio::time::sleep(worker.inner.poll_interval) => {}
                    }
                }
            });
        }
        RunningWorkers { stop, tasks }
    }

    /// Creates the recurring jobs' rows, if that hasn't succeeded yet, then claims up to `limit` due jobs and runs
    /// them concurrently. Returns how many it ran.
    ///
    /// It returns only once every claimed job has finished, so one slow job holds back the whole batch. The started
    /// loops therefore claim one job at a time: a slow job holds only its own loop. Calling this with a larger
    /// `limit` suits tests and one-off runs, not a worker loop.
    pub async fn run_due(&self, limit: u16) -> usize {
        if !self.inner.registered.load(Ordering::Relaxed) {
            self.register_schedules().await;
        }
        let claimed = sqlx::query_as!(
            Claimed,
            "UPDATE job
             SET locked_until = now() + make_interval(secs => $1::float8), attempts = attempts + 1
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
            self.inner.lease.as_secs_f64(),
            &self.inner.kinds,
            i64::from(limit),
        )
        .fetch_all(&self.inner.pool)
        .await;
        let jobs = match claimed {
            Ok(jobs) => jobs,
            Err(error) => {
                tracing::error!(error = %ErrorChain(&error), "couldn't claim jobs");
                return 0;
            }
        };
        let count = jobs.len();
        let mut runs = JoinSet::new();
        for job in jobs {
            let worker = self.clone();
            runs.spawn(async move { worker.run(job).await });
        }
        runs.join_all().await;
        count
    }

    /// Samples the queue into the `jobs.due`, `jobs.dead` and `jobs.lag` gauges. Kinds this worker runs report 0 when
    /// they have no rows, so their series always exist. A failed sample keeps the previous values.
    pub async fn sample_queue(&self) {
        let sampled = sqlx::query_as!(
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
        .fetch_all(&self.inner.pool)
        .await;
        let mut stats = match sampled {
            Ok(stats) => stats,
            Err(error) => {
                tracing::warn!(error = %ErrorChain(&error), "couldn't sample the job queue");
                return;
            }
        };
        for kind in &self.inner.kinds {
            if !stats.iter().any(|s| &s.kind == kind) {
                stats.push(KindStats {
                    kind: kind.clone(),
                    ..KindStats::default()
                });
            }
        }
        *self.inner.stats.lock().unwrap_or_else(PoisonError::into_inner) = stats;
    }

    /// Retried by each [`Worker::run_due`] until it succeeds, so the service may start while Postgres is down.
    async fn register_schedules(&self) {
        for handler in self.inner.handlers.values().filter(|h| h.interval().is_some()) {
            let result = sqlx::query!(
                "INSERT INTO job (kind, unique_key, max_attempts) VALUES ($1, $1, $2)
                 ON CONFLICT (unique_key) DO NOTHING",
                handler.kind().name,
                handler.kind().max_attempts,
            )
            .execute(&self.inner.pool)
            .await;
            if let Err(error) = result {
                tracing::warn!(error = %ErrorChain(&error), "couldn't register the recurring jobs");
                return;
            }
        }
        self.inner.registered.store(true, Ordering::Relaxed);
    }

    async fn run(&self, job: Claimed) {
        let Some(handler) = self.inner.handlers.get(job.kind.as_str()).cloned() else {
            return; // Only kinds with handlers are claimed.
        };
        // A job runs outside any request: a new trace.
        let span = tracing::info_span!(
            parent: None,
            "job",
            otel.name = format!("job {}", job.kind),
            otel.kind = "consumer",
            otel.status_code = tracing::field::Empty,
            job.id = %job.id,
            job.kind = %job.kind,
            job.attempt = job.attempts,
        );
        let result = attempt(handler.clone(), job.payload.clone())
            .instrument(span.clone())
            .await;
        if result.is_err() {
            span.record("otel.status_code", "ERROR");
        }
        self.record(handler.as_ref(), &job, result).instrument(span).await;
    }

    /// Deletes, reschedules or retries `job` after a run that came to `result`.
    async fn record(&self, handler: &dyn JobHandler, job: &Claimed, result: Result<(), JobError>) {
        let interval = handler.interval();
        let outcome = match (&result, interval) {
            (Ok(()), _) => Outcome::Success,
            (Err(_), Some(_)) => Outcome::Retry,
            (Err(_), None) if job.attempts < job.max_attempts => Outcome::Retry,
            (Err(_), None) => Outcome::Dead,
        };
        let last_error = result
            .as_ref()
            .err()
            .map(|error| ErrorChain(error.as_ref()).to_string());
        let saved = match (interval, outcome) {
            (Some(interval), _) => self.reschedule(job, interval, last_error.as_deref(), true).await,
            (None, Outcome::Success) => sqlx::query!(
                "DELETE FROM job WHERE id = $1 AND locked_until = $2",
                job.id,
                job.locked_until,
            )
            .execute(&self.inner.pool)
            .await
            .map(drop),
            (None, _) => {
                let attempts = u32::try_from(job.attempts).unwrap_or(0);
                let delay = backoff(attempts, random_fraction());
                self.reschedule(job, delay, last_error.as_deref(), false).await
            }
        };
        if let Err(error) = saved {
            tracing::error!(job_id = %job.id, error = %ErrorChain(&error), "couldn't record a job's outcome");
        }

        self.inner.runs.add(
            1,
            &[
                KeyValue::new("kind", job.kind.clone()),
                KeyValue::new("outcome", outcome.as_str()),
            ],
        );
        if let Some(error) = last_error {
            let (id, kind, attempt, max) = (job.id, &job.kind, job.attempts, job.max_attempts);
            if outcome == Outcome::Dead {
                tracing::error!(job_id = %id, job_kind = %kind, %error, "job {kind} failed (attempt {attempt} of {max}); giving up");
            } else {
                tracing::warn!(job_id = %id, job_kind = %kind, %error, "job {kind} failed (attempt {attempt} of {max})");
            }
        }
    }

    async fn reschedule(
        &self,
        job: &Claimed,
        delay: Duration,
        last_error: Option<&str>,
        reset_attempts: bool,
    ) -> Result<(), sqlx::Error> {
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
        .execute(&self.inner.pool)
        .await
        .map(drop)
    }
}

/// The `jobs.due`, `jobs.dead` and `jobs.lag` gauges, reporting the last sample in `stats`.
fn queue_gauges(
    meter: &Meter,
    stats: &Arc<Mutex<Vec<KindStats>>>,
) -> (ObservableGauge<u64>, ObservableGauge<u64>, ObservableGauge<f64>) {
    let observe = |value: fn(&KindStats) -> i64| {
        let stats = stats.clone();
        move |observer: &dyn AsyncInstrument<u64>| {
            for s in stats.lock().unwrap_or_else(PoisonError::into_inner).iter() {
                observer.observe(
                    u64::try_from(value(s)).unwrap_or(0),
                    &[KeyValue::new("kind", s.kind.clone())],
                );
            }
        }
    };
    let due = meter
        .u64_observable_gauge("jobs.due")
        .with_description("Jobs due and waiting for a worker, by kind.")
        .with_callback(observe(|s| s.due))
        .build();
    let dead = meter
        .u64_observable_gauge("jobs.dead")
        .with_description("Dead jobs, kept for inspection, by kind.")
        .with_callback(observe(|s| s.dead))
        .build();
    let lag_stats = stats.clone();
    let lag = meter
        .f64_observable_gauge("jobs.lag")
        .with_unit("s")
        .with_description("How long the oldest due job of each kind has waited past its run_at.")
        .with_callback(move |observer| {
            for s in lag_stats.lock().unwrap_or_else(PoisonError::into_inner).iter() {
                observer.observe(s.lag_seconds, &[KeyValue::new("kind", s.kind.clone())]);
            }
        })
        .build();
    (due, dead, lag)
}

/// Runs the handler with its kind's timeout, on its own task so a panic fails the job rather than the worker.
async fn attempt(handler: Arc<dyn JobHandler>, payload: serde_json::Value) -> Result<(), JobError> {
    let timeout = handler.kind().timeout;
    let task = tokio::spawn(async move { handler.handle(payload).await }.in_current_span());
    let abort = task.abort_handle();
    match tokio::time::timeout(timeout, task).await {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => Err(format!("panicked: {error}").into()),
        Err(_) => {
            abort.abort();
            Err(format!("timed out after {timeout:?}").into())
        }
    }
}

/// A random number in `[0, 1)`.
fn random_fraction() -> f64 {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).expect("the OS random number generator is available");
    // The top 53 bits: as many as an f64 holds exactly.
    #[expect(clippy::cast_precision_loss, reason = "53 bits fit an f64 exactly")]
    let fraction = (u64::from_le_bytes(bytes) >> 11) as f64 / (1_u64 << 53) as f64;
    fraction
}

/// The started worker loops.
#[derive(Debug)]
pub struct RunningWorkers {
    stop: watch::Sender<bool>,
    tasks: JoinSet<()>,
}

impl RunningWorkers {
    /// Stops claiming jobs, and waits up to `timeout` for the running ones to finish. A job still running then is
    /// dropped, and reclaimed by another worker once its lease passes.
    pub async fn stop(mut self, timeout: Duration) {
        let _ = self.stop.send(true);
        let finished = tokio::time::timeout(timeout, async { while self.tasks.join_next().await.is_some() {} }).await;
        if finished.is_err() {
            tracing::warn!("jobs still running at shutdown; they'll be reclaimed when their leases pass");
        }
    }
}
