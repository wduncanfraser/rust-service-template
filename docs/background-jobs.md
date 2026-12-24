# Background jobs

Work that must happen after a commit, or on a schedule, runs as a job: a row in the `job` table, run by workers in the
service itself (`core::jobs`). A service enqueues a job with `jobs::enqueue(&mut tx, kind, payload)` inside its own
transaction, so the job exists only if the transaction commits: no window where the change is saved but its follow-up
is lost.

- **Job kinds.** A handler's `jobs::Kind` names the kind and sets how its jobs run: `max_attempts` (default 20, written
  into each job's row at enqueue) and `timeout` (default 4 minutes). These belong to the kind, not the deployment, so
  they're code, not configuration.
- **At least once.** A worker claims a due job with a lease (`FOR UPDATE SKIP LOCKED`, so workers never claim the same
  job), runs it, and deletes it. The lease is the longest handler timeout plus a minute, so a run always times out
  before its job can be reclaimed. A worker that stops mid-run leaves the job to be reclaimed once the lease passes,
  so a handler can run more than once and must be idempotent.
- **Retries.** A failed job is retried after 2^attempts seconds (at most an hour, with jitter). After its kind's
  `max_attempts` it's dead: kept, with its `last_error`, for inspection, and never claimed again. With the one-hour
  cap, 20 attempts span about 5–9 hours; `authorization.delete_tuples` has 100, about 2–4 days, to outlast a long
  OpenFGA outage.
- **Recurring jobs.** A handler with an `interval` is recurring: it has a single row (`unique_key` = its kind), created
  at startup if absent, which the worker reschedules after each run, failed or not. Since a claim is exclusive, it
  runs once across all replicas, with no leader election.
- **Removing a job kind.** Delete its handler. Workers only claim kinds they handle, so its rows go untouched, and the
  hourly `jobs.purge_dead` job deletes them once they've been untouched for `JOBS_RETENTION` (14 days by default), as
  it does dead jobs. The wait
  keeps a rolling deploy or a rollback from losing jobs the other version still runs. To remove a schedule's row at
  once, add a migration: `DELETE FROM job WHERE unique_key = '<kind>'`.
- **Workers.** `JOBS_WORKERS` (default 2) jobs run at once per replica. `0` runs none, so some replicas can serve only
  requests; enqueueing still works. An idle worker looks for due jobs every `JOBS_POLL_INTERVAL` (default `1s`). On
  shutdown, workers finish their current jobs within `SERVER_SHUTDOWN_TIMEOUT`.
- **Observability.** Each run is a `job <kind>` span (a new trace, since a job runs outside any request), counted by
  `jobs_runs_total{kind, outcome}` (`success`, `retry`, `dead`). Failures are logged with `job_id` and `job_kind`.
  Replicas running workers sample the queue every 15 seconds into gauges per kind: `jobs_due` (due and waiting for a
  worker), `jobs_dead`, and `jobs_lag_seconds` (how long the oldest due job has waited past its `run_at`). Every such
  replica reports the same values, so aggregate them with `max`, not `sum`. Alert on a growing lag (workers can't keep
  up, or none are running) and on `increase(jobs_runs_total{outcome="dead"}[5m]) > 0`.

Times come from the database (`now()`), so replicas with skewed clocks agree on what's due. Jobs today:
`authorization.delete_tuples` (see [Authorization](authorization.md)), `jobs.purge_dead` and `idempotency.purge_expired`
(see [Idempotency keys](idempotency.md)).

## Operating jobs

Operating jobs is SQL against the `job` table. A dead job is one whose `attempts` reached `max_attempts`; there's no
separate dead-letter queue, so retrying one is an `UPDATE`:

```sql
-- Jobs by kind: how many, and how many are dead
SELECT kind, count(*), count(*) FILTER (WHERE attempts >= max_attempts) AS dead FROM job GROUP BY kind;

-- Dead jobs of a kind, with their last error
SELECT id, payload, attempts, last_error, updated_at FROM job
WHERE kind = 'authorization.delete_tuples' AND attempts >= max_attempts ORDER BY updated_at DESC;

-- Retry a dead job once its cause is fixed (drop the id condition to retry every dead job of a kind)
UPDATE job SET attempts = 0, run_at = now(), last_error = NULL
WHERE kind = 'authorization.delete_tuples' AND id = '<id>' AND attempts >= max_attempts;

-- Discard a job
DELETE FROM job WHERE id = '<id>';
```

## Limits

**This queue is intentionally minimal.** It covers what a template needs: work that must follow a commit, and a few
schedules. A service whose jobs carry real business work will likely outgrow it, and should extend or replace it to suit
its use cases. Typical additions are an explicit `state` column (with `cancelled`), an error history instead of only
`last_error`, keeping completed jobs for audit, pausing a kind, versioned payloads (a job retried days later may carry
an old shape), and an admin API or UI for inspecting, retrying and discarding jobs, behind operator authorization and
with an audit trail, never under `/api/v1`. Throughput has limits too: each worker loop claims and polls on its own, so
an idle replica runs a claim query per loop each poll interval, and slow jobs can fill every slot and starve other
kinds. At scale, use one poller per replica that claims up to its free slots in one query, per-kind concurrency limits
or separate queues, and `LISTEN`/`NOTIFY` to wake idle workers on enqueue. A dedicated queue library or a message broker
may serve better than growing this one.
