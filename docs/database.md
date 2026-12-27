# Database

The schema is managed with migrations, and sqlx checks every query against it when the code compiles. This doc
covers both, how to change the schema without downtime, and how to size the connection pool.

## Migrations

Migrations are SQL files in `db/migrations/`, run by [dbmate](https://github.com/amacneil/dbmate). dbmate keeps a dump
of the schema in `db/schema.sql`; commit it with the migration.

To change the schema or a query:

1. Create a migration, or edit a query in a repository. A migration is a file
   `db/migrations/<YYYYMMDDHHMMSS>_<name>.sql` with a `-- migrate:up` section and a `-- migrate:down` section;
   `dbmate new <name>` writes one, if you have dbmate installed.
2. Start a migrated database: `docker compose up db dbmate`. Applying a migration also rewrites `db/schema.sql`.
3. Run `make generate-db`. It rewrites `.sqlx/`, the query metadata the sqlx macros check queries against. Commit it.

Builds always use that metadata (`SQLX_OFFLINE` in `.cargo/config.toml`), never a live database, so a query missing from
it fails to compile.

How repositories write queries is in [Architecture](architecture.md#queries).

In an environment, migrations run from a versioned image before the new service version starts; see
[Deployment](deployment.md#migrations-image).

## Changing the schema safely

During a deploy, the old and new versions of the service run at the same time. Migrations run first, while the old
version is still serving, so each migration must work with both.

- **Add first, remove later.** Add a table, or a column that's nullable or has a default, in one release. Remove or
  rename a column only in a later release, once no running version uses it. A rename is an add, a copy and a later drop.
- **Fill large tables from a job.** Backfill a large table in batches from a background job, not in the migration. A
  single huge `UPDATE` holds its locks until it finishes.
- **Don't block queries.** Start a migration that alters a busy table with `SET lock_timeout = '5s';`. An `ALTER TABLE`
  waits for every open transaction on the table, and while it waits, every new query on that table waits behind it. With
  the limit, the migration fails instead, and you run it again later.
- **Build indexes without locking.** On a large table, use `CREATE INDEX CONCURRENTLY`, which doesn't block writes. It
  can't run inside a transaction, so start that migration with `-- migrate:up transaction:false`.

## Pool size

The service keeps a pool of database connections, and a request or job waits for a free one.

- **Per replica.** Each replica has its own pool of `DATABASE_POOLSIZE` connections (10 by default), shared by the API
  and the job workers. The pool opens connections as they're needed, up to that many.
- **The budget.** Every replica's pool, plus migrations, admin sessions and anything else on the server, must fit under
  Postgres's `max_connections` (100 by default). Leave a margin: with the default of 10, that's about 8 replicas. In
  compose, OpenFGA's own database is on the same server.
- **Bigger isn't automatically faster.** Postgres does the work on its CPU cores. Past a few connections per core, extra
  connections wait inside Postgres instead of in the pool. A common starting point is about twice the database's cores.
- **When to raise it.** When requests wait for a connection while the database still has CPU to spare.
  `db_client_connection_count` with `db_client_connection_state="used"` reaching `db_client_connection_max` means every
  connection is busy, and later requests wait.
- **What it buys.** Once the service's own CPUs are the limit, a bigger pool mostly shortens the slowest responses (the
  ones that waited for a connection); it adds little throughput.
- **More replicas than the budget allows.** Put a connection pooler such as PgBouncer in front of Postgres. In its
  transaction mode, check the driver's prepared-statement settings first.
