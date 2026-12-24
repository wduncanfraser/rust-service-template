//! Relationship-based access control (ReBAC).
//!
//! [`AuthorizationService`] is backend-agnostic; [`OpenFgaAuthorizationService`] implements it against an
//! OpenFGA store whose model is `fga/authorization-model.fga`.
//!
//! Relations (`owner`, `editor`, `viewer`) are assigned only on todo lists. A todo inherits `can_read`,
//! `can_write` and `can_delete` from its parent list through a `parent_list` tuple, so todos can't be
//! shared on their own. Adding that is a model change: give `type todo` its own relations and union them
//! with the inherited ones.

mod child_links;
mod jobs;
mod openfga;

use std::fmt;

use async_trait::async_trait;
use uuid::Uuid;

pub use jobs::{DELETE_TUPLES_KIND, DeleteTuplesJobHandler};
pub use openfga::{OpenFgaAuthorizationService, OpenFgaSetupError};

/// A kind of resource, without an id: what [`AuthorizationService::list_resource_ids`] queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceType {
    TodoList,
    Todo,
}

impl ResourceType {
    const ALL: [Self; 2] = [Self::TodoList, Self::Todo];

    /// The type's name in the authorization model (`fga/authorization-model.fga`), such as `todo_list`.
    #[must_use]
    pub fn model_name(self) -> &'static str {
        match self {
            Self::TodoList => "todo_list",
            Self::Todo => "todo",
        }
    }

    /// The type named `name` in the authorization model, if there is one.
    #[must_use]
    pub fn from_model_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.model_name() == name)
    }
}

/// Something a permission is checked on and tuples are written about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resource {
    TodoList(Uuid),
    /// A todo in a list.
    ///
    /// `list_id` isn't part of the todo's identity for authorization: its permissions resolve through its real
    /// `parent_list` tuple, whatever list id a caller names. It builds that tuple, and repositories match on it,
    /// which is what rejects acting on a todo through the wrong list.
    Todo {
        id: Uuid,
        list_id: Uuid,
    },
}

impl Resource {
    /// The resource's id.
    #[must_use]
    pub fn id(self) -> Uuid {
        match self {
            Self::TodoList(id) | Self::Todo { id, .. } => id,
        }
    }

    /// The resource's type.
    #[must_use]
    pub fn resource_type(self) -> ResourceType {
        match self {
            Self::TodoList(_) => ResourceType::TodoList,
            Self::Todo { .. } => ResourceType::Todo,
        }
    }
}

/// A permission checked on a resource. Each is a relation every resource type defines in the model; a
/// feature-specific permission (such as `can_share`) is a new variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    CanRead,
    CanWrite,
    CanDelete,
}

impl Permission {
    /// The relation's name in the model.
    #[must_use]
    pub fn relation(self) -> &'static str {
        match self {
            Self::CanRead => "can_read",
            Self::CanWrite => "can_write",
            Self::CanDelete => "can_delete",
        }
    }
}

/// A relation the services assign. Names must match `fga/authorization-model.fga`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation {
    Owner,
    Editor,
    Viewer,
    ParentList,
}

impl Relation {
    /// The relation's name in the model.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Editor => "editor",
            Self::Viewer => "viewer",
            Self::ParentList => "parent_list",
        }
    }
}

/// A relationship to write or delete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tuple {
    /// A user's relation to a resource, such as `owner`.
    User {
        user_id: String,
        relation: Relation,
        resource: Resource,
    },
    /// A link between resources, such as a todo's `parent_list`, so permissions are inherited instead of
    /// assigned per resource.
    Resource {
        child: Resource,
        relation: Relation,
        parent: Resource,
    },
}

/// The user can see the resource but lacks the permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("missing {} on {resource:?}", permission.relation())]
pub struct Forbidden {
    pub resource: Resource,
    pub permission: Permission,
}

/// The authorization backend failed or returned something unusable. This is an infrastructure failure,
/// never "no access".
#[derive(Debug, thiserror::Error)]
#[error("authorization {operation} failed")]
pub struct AuthorizationFailure {
    operation: &'static str,
    #[source]
    source: Box<dyn std::error::Error + Send + Sync>,
}

impl AuthorizationFailure {
    /// A failure of `operation` (such as `"check"`), caused by `source`.
    pub fn new(operation: &'static str, source: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        Self {
            operation,
            source: source.into(),
        }
    }
}

/// Why [`AuthorizationService::check`] didn't allow an operation.
#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    /// The user has no access to the resource at all. Report the resource as missing (404), so its
    /// existence isn't revealed.
    #[error("resource not found")]
    NotFound,
    /// The user can read the resource but lacks the permission (403).
    #[error(transparent)]
    Forbidden(Forbidden),
    /// The check itself failed.
    #[error(transparent)]
    Failed(#[from] AuthorizationFailure),
}

/// Checks permissions and manages relationship tuples.
#[async_trait]
pub trait AuthorizationService: Send + Sync + fmt::Debug {
    /// Checks that `user_id` has `permission` on `resource`.
    ///
    /// # Errors
    ///
    /// [`CheckError::NotFound`] when the user can't read the resource, [`CheckError::Forbidden`] when they
    /// can read it but lack `permission`, and [`CheckError::Failed`] when the check fails.
    async fn check(&self, user_id: &str, permission: Permission, resource: Resource) -> Result<(), CheckError>;

    /// Lists every resource of `resource_type` that `user_id` has `permission` on, including resources shared
    /// with them, not only ones they created.
    ///
    /// # Errors
    ///
    /// Fails if the backend query fails.
    async fn list_resource_ids(
        &self,
        user_id: &str,
        permission: Permission,
        resource_type: ResourceType,
    ) -> Result<Vec<Uuid>, AuthorizationFailure>;

    /// Writes tuples, all or none.
    ///
    /// # Errors
    ///
    /// Fails if the write fails; nothing is written then.
    async fn write_tuples(&self, tuples: &[Tuple]) -> Result<(), AuthorizationFailure>;

    /// Deletes tuples, all or none.
    ///
    /// # Errors
    ///
    /// Fails if the delete fails; nothing is deleted then.
    async fn delete_tuples(&self, tuples: &[Tuple]) -> Result<(), AuthorizationFailure>;

    /// Deletes every tuple the resource of `resource_type` with `id` takes part in: relations held on it (`owner`,
    /// `editor`, `viewer`) and links pointing at it (its todos' `parent_list`). It takes a type and id rather than a
    /// [`Resource`], since that's all a deletion needs. Call it when a resource is destroyed, so nothing is
    /// orphaned. Idempotent.
    ///
    /// Links pointing at the resource go first and the relations held on it last, so if deletion fails partway the
    /// resource's own grants are the last to go. Whether the deletion is atomic depends on the implementation.
    /// Services don't call it in a request: they enqueue a [`DeleteTuplesJobHandler`] with the row delete, which
    /// calls it after commit and retries it until it succeeds.
    ///
    /// # Errors
    ///
    /// Fails if a read or delete fails.
    async fn delete_all_tuples_for(&self, resource_type: ResourceType, id: Uuid) -> Result<(), AuthorizationFailure>;
}
