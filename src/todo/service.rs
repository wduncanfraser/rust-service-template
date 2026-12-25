//! Todo business logic and authorization.

use std::sync::Arc;

use chrono::Utc;
use sqlx::PgPool;
use uuid::Uuid;

use super::domain::{Todo, TodoFilter, TodoForCreate, TodoForUpdate};
use super::repository;
use crate::core::authorization::{
    AuthorizationFailure, AuthorizationService, CheckError, DELETE_TUPLES_KIND, DeleteTuplesJobHandler, Forbidden,
    Permission, Relation, Resource, ResourceType, Tuple,
};
use crate::core::database::begin_read_snapshot;
use crate::core::idempotency::{self, Idempotency, IdempotencyError, Outcome};
use crate::core::jobs;
use crate::core::page::{Page, PageRequest};
use crate::core::precondition::{self, PreconditionFailed, VersionPrecondition};
use crate::core::repository::RepositoryError;
use crate::core::service::Unexpected;
use crate::core::validation::ValidationErrors;

/// Why a todo operation failed.
#[derive(Debug, thiserror::Error)]
pub enum TodoError {
    /// The todo doesn't exist in that list, or the user can't see it.
    #[error("todo {0} not found")]
    NotFound(Uuid),
    /// The parent list doesn't exist, or the user can't see it.
    #[error("todo list {0} not found")]
    ListNotFound(Uuid),
    #[error(transparent)]
    Forbidden(Forbidden),
    #[error(transparent)]
    Invalid(#[from] ValidationErrors),
    /// The request's idempotency key was used before with a different request.
    #[error("idempotency key already used for a different request")]
    IdempotencyKeyReused,
    /// The todo's version doesn't meet the request's precondition, so nothing changed.
    #[error(transparent)]
    PreconditionFailed(#[from] PreconditionFailed),
    #[error(transparent)]
    Unexpected(#[from] Unexpected),
}

impl From<IdempotencyError> for TodoError {
    fn from(error: IdempotencyError) -> Self {
        match error {
            IdempotencyError::KeyReused => Self::IdempotencyKeyReused,
            IdempotencyError::Unexpected(error) => Self::Unexpected(error),
        }
    }
}

impl TodoError {
    /// Maps a failed check; `not_found` is what "no access" becomes.
    fn from_check(error: CheckError, not_found: Self) -> Self {
        match error {
            CheckError::NotFound => not_found,
            CheckError::Forbidden(forbidden) => Self::Forbidden(forbidden),
            CheckError::Failed(failure) => Self::Unexpected(failure.into()),
        }
    }

    fn from_repository(error: RepositoryError, id: Uuid) -> Self {
        match error {
            RepositoryError::NotFound => Self::NotFound(id),
            error => Self::Unexpected(error.into()),
        }
    }
}

impl From<sqlx::Error> for TodoError {
    fn from(error: sqlx::Error) -> Self {
        Self::Unexpected(error.into())
    }
}

impl From<AuthorizationFailure> for TodoError {
    fn from(error: AuthorizationFailure) -> Self {
        Self::Unexpected(error.into())
    }
}

/// Todo operations, each on behalf of a user.
///
/// Operations on a list's collection (listing, creating) check the parent [`Resource::TodoList`]; operations
/// on an existing todo check the [`Resource::Todo`], which inherits from its list. As in
/// [`TodoListService`](crate::todo_list::service::TodoListService), checks run before the transaction and
/// tuple writes inside it.
#[derive(Debug, Clone)]
pub struct TodoService {
    pool: PgPool,
    authorization: Arc<dyn AuthorizationService>,
    idempotency: Idempotency,
}

impl TodoService {
    #[must_use]
    pub fn new(pool: PgPool, authorization: Arc<dyn AuthorizationService>, idempotency: Idempotency) -> Self {
        Self {
            pool,
            authorization,
            idempotency,
        }
    }

    /// A page of the todos in every list the user can read.
    ///
    /// # Errors
    ///
    /// [`TodoError::Unexpected`] only.
    pub async fn list_all(
        &self,
        user_id: &str,
        filter: TodoFilter,
        page: PageRequest,
    ) -> Result<Page<Todo>, TodoError> {
        let list_ids = self
            .authorization
            .list_resource_ids(user_id, Permission::CanRead, ResourceType::TodoList)
            .await?;
        self.list_in_lists(&list_ids, filter, page).await
    }

    /// A page of one list's todos.
    ///
    /// # Errors
    ///
    /// `ListNotFound` or `Unexpected`.
    pub async fn list_by_list(
        &self,
        user_id: &str,
        list_id: Uuid,
        filter: TodoFilter,
        page: PageRequest,
    ) -> Result<Page<Todo>, TodoError> {
        self.check(
            user_id,
            Permission::CanRead,
            Resource::TodoList(list_id),
            TodoError::ListNotFound(list_id),
        )
        .await?;
        self.list_in_lists(&[list_id], filter, page).await
    }

    /// A todo the user can read.
    ///
    /// # Errors
    ///
    /// `NotFound` or `Unexpected`.
    pub async fn get(&self, user_id: &str, list_id: Uuid, id: Uuid) -> Result<Todo, TodoError> {
        self.check(
            user_id,
            Permission::CanRead,
            Resource::Todo { id, list_id },
            TodoError::NotFound(id),
        )
        .await?;
        let mut conn = self.pool.acquire().await?;
        repository::get(&mut conn, list_id, id)
            .await
            .map_err(|e| TodoError::from_repository(e, id))
    }

    /// Adds a todo to a list, with its `parent_list` tuple written in the same transaction, so a failed tuple
    /// write never leaves a todo nobody can reach. Requires `can_write` on the list.
    ///
    /// With an `idempotent` request, a retry with its key replays the first response instead of creating again; the
    /// key is stored in the same transaction ([`Idempotency::claim`]).
    ///
    /// # Errors
    ///
    /// `Invalid`, `ListNotFound`, `Forbidden`, `IdempotencyKeyReused` or `Unexpected`.
    pub async fn create(
        &self,
        user_id: &str,
        list_id: Uuid,
        input: TodoForCreate,
        idempotent: Option<&idempotency::Request<Todo>>,
    ) -> Result<Outcome<Todo>, TodoError> {
        input.validate()?;
        self.check(
            user_id,
            Permission::CanWrite,
            Resource::TodoList(list_id),
            TodoError::ListNotFound(list_id),
        )
        .await?;
        let mut tx = self.pool.begin().await?;
        let outcome = self
            .idempotency
            .run(&mut tx, idempotent, async |tx| -> Result<Todo, TodoError> {
                let todo = repository::insert(tx, &input.into_save(list_id, user_id))
                    .await
                    .map_err(|error| match error {
                        // A todo's only constraints are its generated id and its list's foreign key: the list was
                        // deleted after the check, before its tuples were.
                        RepositoryError::ConstraintViolation(_) => TodoError::ListNotFound(list_id),
                        error => Unexpected::from(error).into(),
                    })?;
                self.authorization
                    .write_tuples(&[parent_link(todo.id, list_id)])
                    .await?;
                Ok(todo)
            })
            .await?;
        tx.commit().await?;
        Ok(outcome)
    }

    /// Renames a todo and sets its completion. Requires `can_write`.
    ///
    /// It reads the todo under lock, applies the update in the domain (which keeps an existing completion time), and
    /// writes it guarded by the version read. With a `precondition` (the request's `If-Match`), the version read must
    /// meet it, or nothing is written.
    ///
    /// # Errors
    ///
    /// `Invalid`, `NotFound`, `Forbidden`, `PreconditionFailed` or `Unexpected`.
    pub async fn update(
        &self,
        user_id: &str,
        list_id: Uuid,
        input: TodoForUpdate,
        precondition: Option<&VersionPrecondition>,
    ) -> Result<Todo, TodoError> {
        input.validate()?;
        let id = input.id;
        self.check(
            user_id,
            Permission::CanWrite,
            Resource::Todo { id, list_id },
            TodoError::NotFound(id),
        )
        .await?;
        let mut tx = self.pool.begin().await?;
        let current = repository::get_for_update(&mut tx, list_id, id)
            .await
            .map_err(|e| TodoError::from_repository(e, id))?;
        precondition::check(precondition, current.version)?;
        let version = current.version;
        let todo = repository::update(&mut tx, &current.into_save().apply(input, Utc::now()), version)
            .await
            .map_err(Unexpected::from)?;
        tx.commit().await?;
        Ok(todo)
    }

    /// Deletes a todo, and enqueues a [`DeleteTuplesJobHandler`] in the same transaction that deletes its tuples after
    /// commit. Requires `can_delete`.
    ///
    /// With a `precondition` (the request's `If-Match`), the todo is read under lock first and its version must meet
    /// it, or nothing is deleted.
    ///
    /// # Errors
    ///
    /// `NotFound`, `Forbidden`, `PreconditionFailed` or `Unexpected`.
    pub async fn delete(
        &self,
        user_id: &str,
        list_id: Uuid,
        id: Uuid,
        precondition: Option<&VersionPrecondition>,
    ) -> Result<(), TodoError> {
        self.check(
            user_id,
            Permission::CanDelete,
            Resource::Todo { id, list_id },
            TodoError::NotFound(id),
        )
        .await?;
        let mut tx = self.pool.begin().await?;
        let version = match precondition {
            None => None,
            Some(precondition) => {
                let current = repository::get_for_update(&mut tx, list_id, id)
                    .await
                    .map_err(|e| TodoError::from_repository(e, id))?;
                precondition::check(Some(precondition), current.version)?;
                Some(current.version)
            }
        };
        repository::delete(&mut tx, list_id, id, version)
            .await
            .map_err(|e| TodoError::from_repository(e, id))?;
        let resource = Resource::Todo { id, list_id };
        jobs::enqueue(&mut tx, DELETE_TUPLES_KIND, DeleteTuplesJobHandler::payload(resource)).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn list_in_lists(
        &self,
        list_ids: &[Uuid],
        filter: TodoFilter,
        page: PageRequest,
    ) -> Result<Page<Todo>, TodoError> {
        let mut tx = begin_read_snapshot(&self.pool).await?;
        let todos = repository::list_in_lists(&mut tx, list_ids, filter, page)
            .await
            .map_err(Unexpected::from)?;
        tx.commit().await?;
        Ok(todos)
    }

    async fn check(
        &self,
        user_id: &str,
        permission: Permission,
        resource: Resource,
        not_found: TodoError,
    ) -> Result<(), TodoError> {
        self.authorization
            .check(user_id, permission, resource)
            .await
            .map_err(|e| TodoError::from_check(e, not_found))
    }
}

fn parent_link(id: Uuid, list_id: Uuid) -> Tuple {
    Tuple::Resource {
        child: Resource::Todo { id, list_id },
        relation: Relation::ParentList,
        parent: Resource::TodoList(list_id),
    }
}
