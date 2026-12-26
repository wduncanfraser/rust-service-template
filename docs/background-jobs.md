# Background jobs

Some work has to happen after a change is saved, or on a schedule. For example, when a resource is deleted, its
permissions in OpenFGA are cleaned up afterwards. That work runs as a background job: a row in the `job` table, picked
up by workers that run inside the service itself (`core::jobs`).

## Using it

- **Enqueue inside the transaction.** A service calls `jobs::enqueue(&mut tx, kind, payload)` inside its own
  transaction. The job is saved only if the transaction commits, so a change is never saved without its follow-up work.
- **Make the handler safe to repeat.** A job can run more than once (see [How jobs run](#how-jobs-run)), so running it
  twice must have the same effect as running it once.
- **Set limits per kind.** A handler's `jobs::Kind` names the kind and sets `max_attempts` (default 20, stored in each
  job's row when it's enqueued) and `timeout` (default 4 minutes). These belong to the work, not to the deployment, so
  they're set in code, not configuration.
- **Make a job recurring.** Give the handler an `interval`. A recurring kind has a single row, whose `unique_key` is the
  kind, created at startup if it's missing. The worker reschedules it after each run, whether the run failed or not.
  Its runs aren't counted as attempts, so it never dies, even if a run is never recorded. Only one worker can claim it
  at a time, so it runs once across all replicas, with no leader election.

Jobs today: `authorization.delete_tuples` ([Authorization](authorization.md)), `jobs.purge_dead`, and
`idempotency.purge_expired` ([Idempotency keys](idempotency.md)).

## How jobs run

- **At least once.** A worker claims a due job, runs it, and deletes it. The claim is a lease: the worker holds the job
  for the longest handler timeout plus a minute, so a run always times out before its lease ends. If a worker stops
  mid-run, the job can be claimed again once the lease ends. That's why a handler can run twice.
- **No double claims.** Workers claim with `FOR UPDATE SKIP LOCKED`, so two workers never claim the same job.
- **Retries.** A failed job is retried after 2^attempts seconds, at most an hour, with jitter. With that cap, 20
  attempts span about 5–9 hours. `authorization.delete_tuples` allows 100 attempts, about 2–4 days, to outlast a long
  OpenFGA outage.
- **Dead jobs.** A job that has used up its kind's `max_attempts` is dead. It's kept, with its `last_error`, for you to
  inspect, and it's never claimed again.
- **Workers.** Each replica runs up to `JOBS_WORKERS` jobs at once (default 8). With `0`, a replica runs no jobs and
  only serves requests; it can still enqueue them. An idle worker looks for due jobs every `JOBS_POLL_INTERVAL` (default
  `1s`). While Postgres is down, each failed look doubles the wait before the next, up to 30 seconds, so an outage is
  logged a few times a minute instead of every second. On shutdown, workers finish their current jobs within
  `SERVER_SHUTDOWN_TIMEOUT`.
- **Clock.** Times come from the database (`now()`), so replicas whose clocks differ still agree on what's due.
- **Removing a job kind.** Delete its handler. Workers claim only kinds they have a handler for, so the kind's rows are
  left alone. The hourly `jobs.purge_dead` job deletes them once they've gone untouched for `JOBS_RETENTION` (default 14
  days), as it does dead jobs. It deletes them in batches of 1,000 until none are left, so a large backlog never makes
  one statement run long. The wait lets the other version run them during a rolling deploy or a rollback. To remove a
  recurring kind's row at once, add a migration: `DELETE FROM job WHERE unique_key = '<kind>'`.

## Monitoring

- **Traces.** Each run is a `job <kind>` span. It starts a new trace, since a job runs outside any request.
- **Run counts.** `jobs_runs_total{kind, outcome}` counts runs by outcome: `success`, `retry` or `dead`. Failures are
  logged with `job_id` and `job_kind`.
- **Queue gauges.** Replicas that run workers sample the queue every 15 seconds into three gauges per kind: `jobs_due`
  (due and waiting for a worker), `jobs_dead`, and `jobs_lag_seconds` (how long the oldest due job has waited past its
  `run_at`). Every such replica reports the same values, so aggregate them with `max`, not `sum`.
- **Alerts.** Alert on a growing lag, which means workers can't keep up or none are running. Alert on dead jobs with
  `max by (kind) (jobs_dead) > 0`. The gauge counts every dead job, however it died. The `dead` outcome doesn't: a job
  whose last attempt is interrupted, by a restart or a lost lease, dies without a run that records it. The alert keeps
  firing until the dead jobs are retried by hand, deleted, or purged after `JOBS_RETENTION`. That's intended: a dead
  job needs a person.

## Operating jobs

You operate jobs with SQL against the `job` table. A job is dead when its `attempts` has reached `max_attempts`. There's
no separate dead-letter queue.

To retry a dead job:

1. Find it, with its last error:
   ```sql
   SELECT id, payload, attempts, last_error, updated_at FROM job
   WHERE kind = 'authorization.delete_tuples' AND attempts >= max_attempts ORDER BY updated_at DESC;
   ```
2. Fix the cause.
3. Reset it. Drop the `id` condition to retry every dead job of the kind:
   ```sql
   UPDATE job SET attempts = 0, run_at = now(), last_error = NULL
   WHERE kind = 'authorization.delete_tuples' AND id = '<id>' AND attempts >= max_attempts;
   ```

Other queries:

```sql
-- Jobs by kind: how many, and how many are dead
SELECT kind, count(*), count(*) FILTER (WHERE attempts >= max_attempts) AS dead FROM job GROUP BY kind;

-- Discard a job
DELETE FROM job WHERE id = '<id>';
```

## Limits

This queue is deliberately minimal. It covers what a template needs: work that must follow a commit, and a few
schedules. A service whose jobs carry real business work will probably outgrow it, and should extend or replace it.
Typical additions:

- an explicit `state` column, including `cancelled`;
- an error history, not only `last_error`;
- keeping completed jobs for audit;
- pausing a kind;
- versioned payloads, since a job retried days later may carry an old shape;
- an admin API or UI to inspect, retry and discard jobs, behind operator authorization, with an audit trail, and never
  under `/api/v1`.

Throughput is limited too. Each worker claims and polls on its own, so an idle replica runs one claim query per worker
every poll interval, and slow jobs can fill every slot and starve other kinds. At scale, use one poller per replica that
claims up to its free slots in one query. Add per-kind concurrency limits or separate queues, and use `LISTEN`/`NOTIFY`
to wake idle workers when a job is enqueued. A dedicated queue library or a message broker may serve better than growing
this one.
