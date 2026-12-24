# Deployment

The two images a release ships, and how to probe the service.

## Service image

The `Dockerfile` builds a release binary and copies it into `gcr.io/distroless/cc-debian13:nonroot` (no shell or
package manager, non-root). It checks queries against `.sqlx/`, so it needs no database. Dependencies compile in their
own [cargo-chef](https://github.com/LukeMathWalker/cargo-chef) layer, so a code change rebuilds only the service.

## Migrations image

`db/Dockerfile` builds a **migrations image**: dbmate with `db/migrations/` baked in. Build and tag it alongside the
service image so each release ships its schema changes as a versioned artifact, and run it before the new service
version starts (a pre-deploy job, Helm hook or init container):

```bash
docker build -t todo-migrations db
docker run --rm -e DATABASE_URL="postgres://user:pass@host:5432/todo" todo-migrations
```

By default it waits for the database, runs `dbmate migrate --strict` (applies pending migrations in order, never
creates the database), runs as a non-root user, and skips the schema dump. Compose and CI use this image, so its
`FROM` line is the only place the dbmate image version is pinned. Compose overrides it for development: it mounts the
working tree's `db/` and writes `db/schema.sql` back after migrating.

## Health probes

Point the `livenessProbe` at `/health/live`, and the `readinessProbe` (and a `startupProbe`, if you use one) at
`/health/ready`. A Postgres, Redis or OpenFGA outage then takes replicas out of the load balancer instead of restarting
them, which wouldn't bring the dependency back. Database waits are bounded too (`DATABASE_ACQUIRETIMEOUT`,
`DATABASE_STATEMENTTIMEOUT` in [Configuration](../README.md#configuration)), so requests fail fast while Postgres is
down rather than queueing. A statement that's long by design, such as a backfill run as a job, raises its own limit
inside its transaction (`SET LOCAL statement_timeout = '10min'`) instead of loosening the default for every request.
