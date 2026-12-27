# Deployment

A release ships two images: the service, and the migrations that must run before it. This doc covers both, then
shutdown, the ports, the Kubernetes probes, the service's limits and timeouts, and the metrics.

## Service image

The `Dockerfile` builds a release binary and copies it onto `gcr.io/distroless/cc-debian13:nonroot`, so the image has no
shell or package manager and runs as a non-root user. It checks queries against `.sqlx/`, so the build needs no
database. Dependencies compile in their own [cargo-chef](https://github.com/LukeMathWalker/cargo-chef) layer, so a code
change rebuilds only the service.

## Migrations image

`db/Dockerfile` builds the migrations image: dbmate with `db/migrations/` built in. Build and tag it with the service
image, so each release's schema changes ship as a versioned artifact. To release:

1. Build the migrations image alongside the service image, with the same tag:
   ```bash
   docker build -t todo-migrations db
   ```
2. Run the migrations image against the database, before the new service version starts. Use a pre-deploy job, a Helm
   hook or an init container:
   ```bash
   docker run --rm -e DATABASE_URL="postgres://user:pass@host:5432/todo" todo-migrations
   ```
3. Start the new service version.

By default the image waits for the database, then runs `dbmate migrate --strict`: it applies pending migrations in order
and never creates the database. It skips the schema dump. The image is dbmate's static binary on
`distroless/static:nonroot`, so it runs as a non-root user and has no shell, package manager or database clients.

The image expects the database and the `todo` role the service connects as to exist already (`db/dev/init-db.sh` creates
both for compose). The user in `DATABASE_URL` must be able to create the `uuid-ossp` extension and grant
`pg_read_all_data` and `pg_write_all_data` to `todo`, as the first migrations do; on a managed Postgres, that's usually
its admin user.

CI and the integration tests use this image. Compose and CI's schema check use the Dockerfile's `dev` target instead:
the upstream dbmate image, whose `pg_dump` writes `db/schema.sql` back after migrating, with the working tree's `db/`
mounted. The shipped image copies its dbmate from that stage, so the `dev` stage's `FROM` line is the only place the
dbmate version is pinned.

## Shutdown

- **What happens.** On `SIGTERM` the service stops taking new requests. In-flight requests and running jobs get
  `SERVER_SHUTDOWN_TIMEOUT` (15 seconds) to finish. A job still running then is stopped, and another replica runs it
  again once its lease passes.
- **A delay before stopping.** On Kubernetes, a pod is removed from the load balancer at about the same time it gets
  `SIGTERM`, so a few requests can still arrive after shutdown starts. Add a short delay before the signal, with
  Kubernetes's built-in `sleep` action (the image has no shell, so an `exec` of `sleep` won't work):
  ```yaml
  lifecycle:
    preStop:
      sleep:
        seconds: 5
  ```
- **Grace period.** Kubernetes kills the pod after `terminationGracePeriodSeconds` (default 30). Keep it longer than the
  `preStop` delay plus the shutdown time. The defaults fit: 5 + 15 seconds.

## Ports

The service listens on two ports:

- **`SERVER_PORT` (8080)** serves the API, sign-in and logout. Route this one through the ingress.
- **`SERVER_MANAGEMENT_PORT` (9090)** serves `/health/live`, `/health/ready`, `/metrics` and `/logging`, without
  authentication. Never route it through an ingress: kubelet probes and Prometheus reach the pod's ports directly. A
  NetworkPolicy can limit it further, for example to the monitoring namespace.

The API port doesn't serve the management paths, so exposing it never exposes them.

`/logging` matters most: anyone who can reach it can turn logging off, or turn on debug or trace logging, which records
more about each request (at `trace`, the HTTP libraries' output includes headers). To debug one pod, port-forward to
its management port and change its filter there ([Observability](observability.md#logs)).

## Health probes

- **Which endpoint.** On Kubernetes, point the `livenessProbe` at `/health/live`, and the `readinessProbe` (and a
  `startupProbe`, if you use one) at `/health/ready`, both on the management port.
- **Why.** Liveness checks only the process. A Postgres, Redis or OpenFGA outage then takes replicas out of the load
  balancer instead of restarting them, which wouldn't bring the dependency back.
- **Under load.** `/health/ready` checks Postgres through the service's own pool, and each check has 2 seconds. If every
  connection stays busy for longer than that, the check fails and the replica leaves the load balancer until a
  connection frees up. Size the pool so that normal peaks don't do this ([Pool size](database.md#pool-size)).
- **During shutdown.** The management port closes last, so the probes keep answering while in-flight requests finish.

What the endpoints check is in [Observability](observability.md#health).

## Limits and timeouts

- **Bounded waits.** Requests fail fast while Postgres is down, instead of queueing: a wait for a pool connection is
  bounded by `DATABASE_ACQUIRETIMEOUT`, and each statement by `DATABASE_STATEMENTTIMEOUT`
  ([Configuration](../README.md#configuration)).
- **Open files.** Each connection uses a file descriptor. At startup the service raises its soft open-files limit to the
  hard limit, so Docker's default soft limit of 1024 doesn't cap it at about 1,000 connections. The startup log's
  `open files limit` line shows the result. To go higher, raise the hard limit (`ulimits` in compose, or the container
  runtime's default).
- **Clients.** A client has 10 seconds to send a request's headers, and a kept-alive connection waiting for its next
  request is closed after the same 10 seconds. Reading a request's body has no time limit: the ingress or proxy in front
  reads the body before passing the request on, and drops a client that sends it too slowly.
- **Other dependencies.** A session lookup or write gives up after 3 seconds in all, reconnecting within that time if
  the Valkey connection dropped. A call to OpenFGA or Discord waits at most 10 seconds, and connecting to either at most
  5. OpenFGA calls aren't retried: a failed call fails the request, and a job retries through the queue.
- **Long statements.** A statement that's long by design, such as a backfill run as a job, raises its own limit inside
  its transaction (`SET LOCAL statement_timeout = '10min'`) instead of loosening the default for every request.

## Metrics

`/metrics` is served on the management port, without authentication. Point Prometheus at that port on the pod. Then
only what runs inside the cluster can read the service's metrics.
