# Architecture

How the feature modules are layered, how errors and transactions flow, and where business rules live. The code layout is
in the [README](../README.md#layout).

## Layers

Each feature module (`todo_list`, `todo`) has the same four parts:

1. **API** (`api.rs`) implements the generated trait for its tag. It maps between the contract types and domain types,
   and turns service errors into Problem Details.
2. **Service** (`service.rs`) has one method per operation, called on behalf of a user. It validates the input
   (`core::validation`), checks permissions, and runs the repository calls in a transaction.
3. **Repository** (`repository.rs`) is a set of async functions, one per query. Each takes a `&mut PgConnection` (a
   pooled connection, or `&mut *tx`), so the service decides where the transaction begins and ends.
4. **Domain** (`domain.rs`) holds the plain types and the update rules.

## Errors

Each layer has its own error type:

- a repository function returns `RepositoryResult<T>`;
- a service returns one error enum per module, such as `TodoListError` or `TodoError`;
- the API layer's `problem` function turns that into a Problem Details response.

## Transactions

- **Checks come before the transaction**, so a pooled connection is never held across an OpenFGA call.
- **Tuple writes come inside it.** Creating a list writes its `owner` tuple before the commit. If the write fails, the
  row is rolled back, so nothing is saved that nobody can reach.
- **Tuple deletes come after it.** Deleting a list or todo enqueues an `authorization.delete_tuples` [background
  job](background-jobs.md) in the transaction that deletes the row, and the job deletes the tuples after the commit.
- **Consistent pages.** A paged listing runs its count and page queries in `core::database::begin_read_snapshot`, a
  `REPEATABLE READ READ ONLY` transaction, so the total always agrees with the rows.
- **Locks.** `get_for_update` reads a row with `FOR NO KEY UPDATE` ([Concurrency](concurrency.md#how-it-works)), waiting
  at most 5 seconds for the lock (`lock_timeout`). A wait that times out is `RepositoryError::LockTimeout`, and the
  request a 500, rather than a request holding a pooled connection indefinitely.

## Business rules

Business rules live in the domain, not in SQL:

1. An update reads the row under a lock.
2. It applies the change through the domain model. For example, `TodoForSave::apply` keeps an existing completion time.
3. It writes every field of the `...ForSave` model with an explicit `update`, guarded by the version it read.

Which fields may change is a domain rule, so the repository adds only the version increment and its guard ([Concurrent
updates](concurrency.md)). There's no upsert: a create is a plain `insert`, so an existing id is a constraint violation,
never an overwrite.

## Queries

- **Checked at compile time.** Queries are `query!` and `query_as!` macros, checked against the schema when the code
  compiles ([Database](database.md)).
- **Optional filters** are nullable parameters (`$2::bool IS NULL OR ...`). For many optional criteria, use
  `sqlx::QueryBuilder`, which is checked only at run time.
- **Todos are always matched on their id and their list id.** Authorization finds a todo's permissions through its real
  parent list, whatever list id the URL names. Matching on both ids stops a caller acting on a permitted todo through
  another list's URL.
