# Architecture

How the feature modules split into repositories and services, how transactions and authorization checks are ordered, and
where business rules live. The code layout is in the [README](../README.md#layout).

## Data layer

Each feature module has a `domain` module and a `repository` module of async functions, one per query, returning
`RepositoryResult<T>`. A repository function takes a `&mut PgConnection` (a pooled connection, or `&mut *tx`), so the
service decides the transaction boundary.

- **Locking.** `get_for_update` reads a row `FOR UPDATE` under a 5-second `lock_timeout`, so a contended lock becomes
  `RepositoryError::LockTimeout` instead of holding a pooled connection.
- **Writes are explicit.** A create is a plain `insert`, so an existing id is a constraint violation rather than an
  overwrite, and an update is an `update` guarded by the version read (see [Concurrent updates](concurrency.md)).
  There's no upsert. Both write every field of the `...ForSave` model. Business rules stay in the domain, not in SQL:
  the service applies the change to the row it read (`TodoForSave::apply` keeps an existing completion time), and which
  fields may change is the domain's rule, so the repository adds only the version increment and its guard.
- **Paged listings** run their count and page queries in `core::database::begin_read_snapshot`, a `REPEATABLE READ
  READ ONLY` transaction, so the total always agrees with the rows.
- **Queries** are `query!`/`query_as!` macros, checked at compile time. Optional filters are nullable parameters
  (`$2::bool IS NULL OR ...`); for many optional criteria, use `sqlx::QueryBuilder`, which is checked only at run time.
- **Todos are always matched on their id and their list id.** Authorization resolves a todo through its real parent
  list, whatever list id the URL names, so this match stops acting on a permitted todo through another list.

## Services

Each feature module has a `service` with one method per operation, called on behalf of a user. A service validates its
input (`core::validation`), checks permissions, and runs the repository calls in a transaction. It returns one error
enum per module (`TodoListError`, `TodoError`).

- **Checks come before the transaction**, so a pooled connection is never held across an OpenFGA call.
- **Tuple writes come inside it.** Creating a list writes its `owner` tuple before the commit; if the write fails, the
  row rolls back, so nothing is saved that nobody can reach.
- **Tuple deletes come after it.** Deleting a list or todo enqueues an `authorization.delete_tuples` [background
  job](background-jobs.md) in the transaction that deletes the row; the job deletes the tuples after commit.
