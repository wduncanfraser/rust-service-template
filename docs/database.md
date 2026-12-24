# Database

Migrations, the schema dump, and the query metadata sqlx checks queries against.

After adding or changing a query, or adding a migration, start a migrated database (`docker compose up db dbmate`) and
run `make generate-db`. It rewrites `.sqlx/`, the query metadata the sqlx macros check queries against. Builds always
use that cache (`SQLX_OFFLINE` in `.cargo/config.toml`), never a live database, so a query missing from it fails to
compile. Applying migrations with dbmate also re-dumps `db/schema.sql`; commit that too.

How repositories are written (compile-checked queries, locking, explicit writes) is in
[Architecture](architecture.md#data-layer). Migrations ship to an environment as a versioned image, run before the new
service version starts; see [Deployment](deployment.md#migrations-image).
