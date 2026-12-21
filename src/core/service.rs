//! Shared by every service.

use crate::core::authorization::AuthorizationFailure;
use crate::core::repository::RepositoryError;

/// A failure the caller can't act on: the database or the authorization backend failed. Every service error
/// type has an `Unexpected` variant carrying one.
#[derive(Debug, thiserror::Error)]
pub enum Unexpected {
    #[error(transparent)]
    Database(#[from] RepositoryError),
    #[error(transparent)]
    Authorization(#[from] AuthorizationFailure),
}

impl From<sqlx::Error> for Unexpected {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error.into())
    }
}
