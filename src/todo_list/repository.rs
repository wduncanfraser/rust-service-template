//! `todo_list` queries. See [`crate::core::repository`] for the connection conventions.

use sqlx::{PgConnection, PgTransaction};
use uuid::Uuid;

use crate::core::page::{Page, PageRequest};
use crate::core::repository::{
    DEFAULT_LOCK_TIMEOUT, RepositoryError, RepositoryResult, expect_one, set_local_lock_timeout, total_rows,
};
use crate::todo_list::domain::{TodoList, TodoListForSave};

/// One page of the given lists, oldest first.
///
/// Runs a count and a page query: call it in a read snapshot
/// ([`crate::core::database::begin_read_snapshot`]) so the total matches the rows.
///
/// # Errors
///
/// Returns an error if a query fails.
#[tracing::instrument(
    name = "SELECT todo_list",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "SELECT", db.collection.name = "todo_list")
)]
pub async fn list_by_ids(
    conn: &mut PgConnection,
    ids: &[Uuid],
    request: PageRequest,
) -> RepositoryResult<Page<TodoList>> {
    if ids.is_empty() {
        return Ok(Page::empty(request));
    }
    let count = sqlx::query_scalar!("SELECT count(*) FROM todo_list WHERE id = ANY($1)", ids)
        .fetch_one(&mut *conn)
        .await?;
    let data = sqlx::query_as!(
        TodoList,
        "SELECT id, name, description, created_by_user_id, created_at, updated_at
         FROM todo_list
         WHERE id = ANY($1)
         ORDER BY created_at ASC
         LIMIT $2 OFFSET $3",
        ids,
        request.limit(),
        request.offset(),
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(Page {
        data,
        request,
        total_rows: total_rows(count),
    })
}

/// A todo list.
///
/// # Errors
///
/// Returns [`RepositoryError::NotFound`] if there's no such list, or an error if the query fails.
#[tracing::instrument(
    name = "SELECT todo_list",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "SELECT", db.collection.name = "todo_list")
)]
pub async fn get(conn: &mut PgConnection, id: Uuid) -> RepositoryResult<TodoList> {
    sqlx::query_as!(
        TodoList,
        "SELECT id, name, description, created_by_user_id, created_at, updated_at FROM todo_list WHERE id = $1",
        id,
    )
    .fetch_optional(conn)
    .await?
    .ok_or(RepositoryError::NotFound)
}

/// A todo list, locked for update until the transaction ends. Waits at most
/// [`DEFAULT_LOCK_TIMEOUT`] for the lock.
///
/// # Errors
///
/// Returns [`RepositoryError::NotFound`] if there's no such list, [`RepositoryError::LockTimeout`] if
/// the lock wait times out, or an error if a query fails.
#[tracing::instrument(
    name = "SELECT todo_list",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "SELECT", db.collection.name = "todo_list")
)]
pub async fn get_for_update(tx: &mut PgTransaction<'_>, id: Uuid) -> RepositoryResult<TodoList> {
    set_local_lock_timeout(tx, DEFAULT_LOCK_TIMEOUT).await?;
    sqlx::query_as!(
        TodoList,
        "SELECT id, name, description, created_by_user_id, created_at, updated_at
         FROM todo_list WHERE id = $1 FOR UPDATE",
        id,
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(RepositoryError::NotFound)
}

/// Inserts a todo list, or updates its name and description if it exists, and returns the stored row.
///
/// # Errors
///
/// Returns an error if the query fails.
#[tracing::instrument(
    name = "INSERT todo_list",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "INSERT", db.collection.name = "todo_list")
)]
pub async fn upsert(conn: &mut PgConnection, list: &TodoListForSave) -> RepositoryResult<TodoList> {
    Ok(sqlx::query_as!(
        TodoList,
        "INSERT INTO todo_list (id, name, description, created_by_user_id)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (id) DO UPDATE SET name = excluded.name, description = excluded.description
         RETURNING id, name, description, created_by_user_id, created_at, updated_at",
        list.id,
        list.name,
        list.description,
        list.created_by_user_id,
    )
    .fetch_one(conn)
    .await?)
}

/// Deletes a todo list. Its todos go with it (`ON DELETE CASCADE`).
///
/// # Errors
///
/// Returns [`RepositoryError::NotFound`] if there's no such list, or an error if the query fails.
#[tracing::instrument(
    name = "DELETE todo_list",
    skip_all,
    fields(otel.kind = "client", db.system.name = "postgresql", db.operation.name = "DELETE", db.collection.name = "todo_list")
)]
pub async fn delete(conn: &mut PgConnection, id: Uuid) -> RepositoryResult<()> {
    let result = sqlx::query!("DELETE FROM todo_list WHERE id = $1", id)
        .execute(conn)
        .await?;
    expect_one(&result)
}
