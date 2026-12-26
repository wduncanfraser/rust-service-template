# Deployment

A release ships two images: the service, and the migrations that must run before it. This doc covers both, and how to
point Kubernetes probes at the service.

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

## Health probes

- **Which endpoint.** On Kubernetes, point the `livenessProbe` at `/health/live`, and the `readinessProbe` (and a
  `startupProbe`, if you use one) at `/health/ready`.
- **Why.** Liveness checks only the process. A Postgres, Redis or OpenFGA outage then takes replicas out of the load
  balancer instead of restarting them, which wouldn't bring the dependency back.
- **Not public.** Probes reach the pod directly, so keep `/health/live` and `/health/ready` off the public ingress, like
  [`/metrics`](#metrics). Their bodies say only which checks are up, but nothing outside the cluster needs them.
- **Bounded waits.** Requests fail fast while Postgres is down, instead of queueing: a wait for a pool connection is
  bounded by `DATABASE_ACQUIRETIMEOUT`, and each statement by `DATABASE_STATEMENTTIMEOUT`
  ([Configuration](../README.md#configuration)).
- **Clients.** A client has 10 seconds to send a request's headers, and a kept-alive connection waiting for its next
  request is closed after the same 10 seconds. Reading a request's body has no time limit: the ingress or proxy in front
  reads the body before passing the request on, and drops a client that sends it too slowly.
- **Other dependencies.** A session lookup or write gives up after 3 seconds in all, reconnecting within that time if
  the Valkey connection dropped. A call to OpenFGA or Discord waits at most 10 seconds, and connecting to either at most
  5. OpenFGA calls aren't retried: a failed call fails the request, and a job retries through the queue.
- **Long statements.** A statement that's long by design, such as a backfill run as a job, raises its own limit inside
  its transaction (`SET LOCAL statement_timeout = '10min'`) instead of loosening the default for every request.

What the endpoints check is in [Observability](observability.md#health).

## Metrics

`/metrics` is served on the API's port, without authentication. Don't route it through the public ingress: let
Prometheus scrape the pod directly. Then only what runs inside the cluster can read the service's metrics.
