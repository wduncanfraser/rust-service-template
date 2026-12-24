//! Todo-list business logic and authorization.

use std::sync::Arc;

use sqlx::PgPool;
use uuid::Uuid;

use super::domain::{TodoList, TodoListForCreate, TodoListForUpdate};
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

/// Why a todo-list operation failed.
#[derive(Debug, thiserror::Error)]
pub enum TodoListError {
    /// The list doesn't exist, or the user can't see it.
    #[error("todo list {0} not found")]
    NotFound(Uuid),
    #[error(transparent)]
    Forbidden(Forbidden),
    #[error(transparent)]
    Invalid(#[from] ValidationErrors),
    /// The request's idempotency key was used before with a different request.
    #[error("idempotency key already used for a different request")]
    IdempotencyKeyReused,
    /// The list's version doesn't meet the request's precondition, so nothing changed.
    #[error(transparent)]
    PreconditionFailed(#[from] PreconditionFailed),
    #[error(transparent)]
    Unexpected(#[from] Unexpected),
}

impl From<IdempotencyError> for TodoListError {
    fn from(error: IdempotencyError) -> Self {
        match error {
            IdempotencyError::KeyReused => Self::IdempotencyKeyReused,
            IdempotencyError::Unexpected(error) => Self::Unexpected(error),
        }
    }
}

impl TodoListError {
    fn from_check(error: CheckError, id: Uuid) -> Self {
        match error {
            CheckError::NotFound => Self::NotFound(id),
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

impl From<sqlx::Error> for TodoListError {
    fn from(error: sqlx::Error) -> Self {
        Self::Unexpected(error.into())
    }
}

impl From<AuthorizationFailure> for TodoListError {
    fn from(error: AuthorizationFailure) -> Self {
        Self::Unexpected(error.into())
    }
}

/// Todo-list operations, each on behalf of a user.
///
/// Permission checks run before a transaction begins, so a pooled connection is never held across an
/// OpenFGA call. Tuple writes and deletes run inside the transaction, before it commits, so a failed tuple
/// write rolls the row change back: a list is never saved without its owner tuple.
#[derive(Debug, Clone)]
pub struct TodoListService {
    pool: PgPool,
    authorization: Arc<dyn AuthorizationService>,
    idempotency: Idempotency,
}

impl TodoListService {
    #[must_use]
    pub fn new(pool: PgPool, authorization: Arc<dyn AuthorizationService>, idempotency: Idempotency) -> Self {
        Self {
            pool,
            authorization,
            idempotency,
        }
    }

    /// A page of the lists the user can read, including lists shared with them.
    ///
    /// # Errors
    ///
    /// [`TodoListError::Unexpected`] only.
    pub async fn list(&self, user_id: &str, page: PageRequest) -> Result<Page<TodoList>, TodoListError> {
        let ids = self
            .authorization
            .list_resource_ids(user_id, Permission::CanRead, ResourceType::TodoList)
            .await?;
        let mut tx = begin_read_snapshot(&self.pool).await?;
        let lists = repository::list_by_ids(&mut tx, &ids, page)
            .await
            .map_err(Unexpected::from)?;
        tx.commit().await?;
        Ok(lists)
    }

    /// A list the user can read.
    ///
    /// # Errors
    ///
    /// `NotFound` or `Unexpected`.
    pub async fn get(&self, user_id: &str, id: Uuid) -> Result<TodoList, TodoListError> {
        self.check(user_id, Permission::CanRead, id).await?;
        let mut conn = self.pool.acquire().await?;
        repository::get(&mut conn, id)
            .await
            .map_err(|e| TodoListError::from_repository(e, id))
    }

    /// Creates a list owned by the user.
    ///
    /// With an `idempotent` request, a retry with its key replays the first response instead of creating again; the
    /// key is stored in the same transaction ([`Idempotency::claim`]).
    ///
    /// # Errors
    ///
    /// `Invalid`, `IdempotencyKeyReused` or `Unexpected`.
    pub async fn create(
        &self,
        user_id: &str,
        input: TodoListForCreate,
        idempotent: Option<&idempotency::Request<TodoList>>,
    ) -> Result<Outcome<TodoList>, TodoListError> {
        input.validate()?;
        let mut tx = self.pool.begin().await?;
        let outcome = self
            .idempotency
            .run(&mut tx, idempotent, async |tx| -> Result<TodoList, TodoListError> {
                let list = repository::insert(tx, &input.into_save(user_id))
                    .await
                    .map_err(Unexpected::from)?;
                let owner = Tuple::User {
                    user_id: user_id.to_owned(),
                    relation: Relation::Owner,
                    resource: Resource::TodoList(list.id),
                };
                self.authorization.write_tuples(&[owner]).await?;
                Ok(list)
            })
            .await?;
        tx.commit().await?;
        Ok(outcome)
    }

    /// Renames a list or changes its description. Requires `can_write`.
    ///
    /// It reads the list under lock, applies the update in the domain, and writes it guarded by the version read.
    /// With a `precondition` (the request's `If-Match`), the version read must meet it, or nothing is written.
    ///
    /// # Errors
    ///
    /// `Invalid`, `NotFound`, `Forbidden`, `PreconditionFailed` or `Unexpected`.
    pub async fn update(
        &self,
        user_id: &str,
        input: TodoListForUpdate,
        precondition: Option<&VersionPrecondition>,
    ) -> Result<TodoList, TodoListError> {
        input.validate()?;
        let id = input.id;
        self.check(user_id, Permission::CanWrite, id).await?;
        let mut tx = self.pool.begin().await?;
        let current = repository::get_for_update(&mut tx, id)
            .await
            .map_err(|e| TodoListError::from_repository(e, id))?;
        precondition::check(precondition, current.version)?;
        let version = current.version;
        let list = repository::update(&mut tx, &current.into_save().apply(input), version)
            .await
            .map_err(Unexpected::from)?;
        tx.commit().await?;
        Ok(list)
    }

    /// Deletes a list and its todos (by cascade), and enqueues a [`DeleteTuplesJobHandler`] in the same transaction that
    /// deletes every tuple involving it after commit: its `owner`, `editor` and `viewer` relations and its todos'
    /// `parent_list` links. Requires `can_delete`.
    ///
    /// With a `precondition` (the request's `If-Match`), the list is read under lock first and its version must meet
    /// it, or nothing is deleted.
    ///
    /// # Errors
    ///
    /// `NotFound`, `Forbidden`, `PreconditionFailed` or `Unexpected`.
    pub async fn delete(
        &self,
        user_id: &str,
        id: Uuid,
        precondition: Option<&VersionPrecondition>,
    ) -> Result<(), TodoListError> {
        self.check(user_id, Permission::CanDelete, id).await?;
        let mut tx = self.pool.begin().await?;
        let version = match precondition {
            None => None,
            Some(precondition) => {
                let current = repository::get_for_update(&mut tx, id)
                    .await
                    .map_err(|e| TodoListError::from_repository(e, id))?;
                precondition::check(Some(precondition), current.version)?;
                Some(current.version)
            }
        };
        repository::delete(&mut tx, id, version)
            .await
            .map_err(|e| TodoListError::from_repository(e, id))?;
        jobs::enqueue(
            &mut tx,
            DELETE_TUPLES_KIND,
            DeleteTuplesJobHandler::payload(Resource::TodoList(id)),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn check(&self, user_id: &str, permission: Permission, id: Uuid) -> Result<(), TodoListError> {
        self.authorization
            .check(user_id, permission, Resource::TodoList(id))
            .await
            .map_err(|e| TodoListError::from_check(e, id))
    }
}
