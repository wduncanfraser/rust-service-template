//! `todo` queries. See [`crate::core::repository`] for the connection conventions.
//!
//! Every single-todo query matches on the todo's id **and** its list id. That's a security
//! invariant, not a convenience filter: authorization resolves a todo's permissions through its real
//! parent list whatever list id the URL names, so this match is what rejects acting on a permitted
//! todo through the wrong list. Don't drop it.

use sqlx::{PgConnection, PgTransaction};
use uuid::Uuid;

use crate::core::page::{Page, PageRequest};
use crate::core::repository::{
    DEFAULT_LOCK_TIMEOUT, RepositoryError, RepositoryResult, expect_one, set_local_lock_timeout, total_rows,
};
use crate::todo::domain::{Todo, TodoFilter, TodoForSave};

/// One page of the todos in the given lists, narrowed by `filter`, oldest first (then by id, so rows created together
/// keep one order).
///
/// The filter is a nullable parameter (`$2::bool IS NULL OR ...`), which keeps the query static and
/// checked at compile time. For a search with many optional criteria, build the query with
/// `sqlx::QueryBuilder` instead.
///
/// Runs a count and a page query: call it in a read snapshot
/// ([`crate::core::database::begin_read_snapshot`]) so the total matches the rows.
///
/// # Errors
///
/// Returns an error if a query fails.
#[tracing::instrument(
    name = "SELECT todo",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "SELECT", db.collection.name = "todo")
)]
pub async fn list_in_lists(
    conn: &mut PgConnection,
    list_ids: &[Uuid],
    filter: TodoFilter,
    request: PageRequest,
) -> RepositoryResult<Page<Todo>> {
    if list_ids.is_empty() {
        return Ok(Page::empty(request, 0));
    }
    let count = sqlx::query_scalar!(
        "SELECT count(*) FROM todo
         WHERE todo_list_id = ANY($1) AND ($2::bool IS NULL OR (completed_at IS NOT NULL) = $2)",
        list_ids,
        filter.completed,
    )
    .fetch_one(&mut *conn)
    .await?;
    let total_rows = total_rows(count);
    if request.is_past(total_rows) {
        return Ok(Page::empty(request, total_rows));
    }
    let data = sqlx::query_as!(
        Todo,
        "SELECT id, name, completed_at, todo_list_id, created_by_user_id, created_at, updated_at, version
         FROM todo
         WHERE todo_list_id = ANY($1) AND ($2::bool IS NULL OR (completed_at IS NOT NULL) = $2)
         ORDER BY created_at ASC, id ASC
         LIMIT $3 OFFSET $4",
        list_ids,
        filter.completed,
        request.limit(),
        request.offset(),
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(Page {
        data,
        request,
        total_rows,
    })
}

/// A todo in a list.
///
/// # Errors
///
/// Returns [`RepositoryError::NotFound`] if the list has no such todo, or an error if the query fails.
#[tracing::instrument(
    name = "SELECT todo",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "SELECT", db.collection.name = "todo")
)]
pub async fn get(conn: &mut PgConnection, list_id: Uuid, id: Uuid) -> RepositoryResult<Todo> {
    sqlx::query_as!(
        Todo,
        "SELECT id, name, completed_at, todo_list_id, created_by_user_id, created_at, updated_at, version
         FROM todo WHERE id = $1 AND todo_list_id = $2",
        id,
        list_id,
    )
    .fetch_optional(conn)
    .await?
    .ok_or(RepositoryError::NotFound)
}

/// A todo in a list, locked for update until the transaction ends. Waits at most
/// [`DEFAULT_LOCK_TIMEOUT`] for the lock.
///
/// # Errors
///
/// Returns [`RepositoryError::NotFound`] if the list has no such todo, [`RepositoryError::LockTimeout`]
/// if the lock wait times out, or an error if a query fails.
#[tracing::instrument(
    name = "SELECT todo",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "SELECT", db.collection.name = "todo")
)]
pub async fn get_for_update(tx: &mut PgTransaction<'_>, list_id: Uuid, id: Uuid) -> RepositoryResult<Todo> {
    set_local_lock_timeout(tx, DEFAULT_LOCK_TIMEOUT).await?;
    sqlx::query_as!(
        Todo,
        "SELECT id, name, completed_at, todo_list_id, created_by_user_id, created_at, updated_at, version
         FROM todo WHERE id = $1 AND todo_list_id = $2 FOR NO KEY UPDATE",
        id,
        list_id,
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(RepositoryError::NotFound)
}

/// Inserts a new todo at version 1 and returns the stored row. An existing id is a constraint violation, never an
/// overwrite.
///
/// # Errors
///
/// Returns [`RepositoryError::ConstraintViolation`] if the list doesn't exist, or an error if the
/// query fails.
#[tracing::instrument(
    name = "INSERT todo",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "INSERT", db.collection.name = "todo")
)]
pub async fn insert(conn: &mut PgConnection, todo: &TodoForSave) -> RepositoryResult<Todo> {
    Ok(sqlx::query_as!(
        Todo,
        "INSERT INTO todo (id, name, completed_at, todo_list_id, created_by_user_id)
         VALUES ($1, $2, $3, $4, $5)
         RETURNING id, name, completed_at, todo_list_id, created_by_user_id, created_at, updated_at, version",
        todo.id,
        todo.name,
        todo.completed_at,
        todo.todo_list_id,
        todo.created_by_user_id,
    )
    .fetch_one(conn)
    .await?)
}

/// Persists what the domain saves (every field of `todo`, as [`insert`] does; which may change is the domain's rule)
/// and increments the version. The write is guarded by `version`, the version the caller read under lock, so it can't
/// overwrite a change it didn't see.
///
/// # Errors
///
/// Returns [`RepositoryError::NotFound`] if the todo is gone or its version is no longer `version`, or an error if
/// the query fails.
#[tracing::instrument(
    name = "UPDATE todo",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "UPDATE", db.collection.name = "todo")
)]
pub async fn update(conn: &mut PgConnection, todo: &TodoForSave, version: i64) -> RepositoryResult<Todo> {
    sqlx::query_as!(
        Todo,
        "UPDATE todo SET name = $3, completed_at = $4, todo_list_id = $2, created_by_user_id = $5, version = version + 1
         WHERE id = $1 AND todo_list_id = $2 AND version = $6
         RETURNING id, name, completed_at, todo_list_id, created_by_user_id, created_at, updated_at, version",
        todo.id,
        todo.todo_list_id,
        todo.name,
        todo.completed_at,
        todo.created_by_user_id,
        version,
    )
    .fetch_optional(conn)
    .await?
    .ok_or(RepositoryError::NotFound)
}

/// Deletes a todo in a list. With a `version`, it deletes only if the todo is still at that version.
///
/// # Errors
///
/// Returns [`RepositoryError::NotFound`] if the list has no such todo, or an error if the query fails.
#[tracing::instrument(
    name = "DELETE todo",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "DELETE", db.collection.name = "todo")
)]
pub async fn delete(conn: &mut PgConnection, list_id: Uuid, id: Uuid, version: Option<i64>) -> RepositoryResult<()> {
    let result = match version {
        None => {
            sqlx::query!("DELETE FROM todo WHERE id = $1 AND todo_list_id = $2", id, list_id)
                .execute(conn)
                .await?
        }
        Some(version) => {
            sqlx::query!(
                "DELETE FROM todo WHERE id = $1 AND todo_list_id = $2 AND version = $3",
                id,
                list_id,
                version,
            )
            .execute(conn)
            .await?
        }
    };
    expect_one(&result)
}
