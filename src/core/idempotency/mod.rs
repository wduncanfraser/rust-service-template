//! Makes creates safe to retry. A request that sends an `Idempotency-Key` creates once; a retry with the same key
//! and the same request gets the first response again. The key is stored in the create's own transaction, so it
//! commits or rolls back with what was created.
//!
//! A service runs its create through [`Idempotency::run`] inside its transaction. The key's row and its queries are
//! internal to this module.

mod purge;
mod repository;

use std::time::Duration;

use sha2::{Digest, Sha256};
use sqlx::PgConnection;

pub use purge::{PURGE_KIND, PurgeJobHandler};

use crate::core::repository::RepositoryError;
use crate::core::service::Unexpected;

/// The header a client sends to make a create idempotent.
pub const HEADER: &str = "Idempotency-Key";

/// An `Idempotency-Key` a user sent, with the fingerprint of the request that carried it. Keys are scoped to their
/// user, so two users' identical keys are different keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub user_id: String,
    pub key: String,
    pub fingerprint: String,
}

/// The hex SHA-256 of `METHOD path\nbody`: the request path without its query string, in lower case (an id may be
/// spelled in either), and the body's bytes as sent. A retry must match it byte for byte, so the same body re-encoded
/// (other whitespace, other member order) is a different request.
#[must_use]
pub fn fingerprint(method: &str, path: &str, body: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("{method} {}\n", path.to_lowercase()).as_bytes());
    hasher.update(body);
    hex::encode(hasher.finalize())
}

/// What a retry replays: the first request's status and body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub body: String,
}

/// A key as a retry finds it: the first request's fingerprint, and the response to replay (`None` for a row no
/// create finished).
#[derive(Debug, Clone, PartialEq, Eq)]
struct StoredKey {
    fingerprint: String,
    response: Option<Response>,
}

/// What makes a create idempotent: the key, and the response to store for it. `encode` renders the created value as
/// the response body; it comes from the handler, so services never see API types.
#[derive(Debug, Clone)]
pub struct Request<T> {
    pub key: Key,
    pub status: u16,
    pub encode: fn(&T) -> serde_json::Result<String>,
}

/// The outcome of an idempotent create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome<T> {
    /// The create ran.
    Created(T),
    /// The key was used before with the same request: nothing was created, and this is the first response.
    Replayed(Response),
}

impl<T> Outcome<T> {
    /// The created value; `None` for a replay.
    #[must_use]
    pub fn created(self) -> Option<T> {
        match self {
            Self::Created(value) => Some(value),
            Self::Replayed(_) => None,
        }
    }
}

/// Why an idempotent create couldn't run.
#[derive(Debug, thiserror::Error)]
pub enum IdempotencyError {
    /// The key was used before with a different request (another body, or another endpoint).
    #[error("idempotency key already used for a different request")]
    KeyReused,
    #[error(transparent)]
    Unexpected(#[from] Unexpected),
}

impl From<RepositoryError> for IdempotencyError {
    fn from(error: RepositoryError) -> Self {
        Self::Unexpected(error.into())
    }
}

/// Runs creates idempotently, with their keys in the `idempotency_key` table.
#[derive(Debug, Clone)]
pub struct Idempotency {
    ttl: Duration,
}

impl Idempotency {
    /// Keys remembered for `ttl`.
    #[must_use]
    pub const fn new(ttl: Duration) -> Self {
        Self { ttl }
    }

    /// Runs `create` in `tx`, the caller's transaction, unless `request`'s key was used before. With no `request` it
    /// just runs `create`. The caller commits `tx` whatever the outcome: the key's row commits or rolls back with what
    /// was created, so a failed create stores nothing and its key can be retried.
    ///
    /// A concurrent request with the same key waits for this transaction, then replays its response.
    ///
    /// Returns [`Outcome::Created`], or [`Outcome::Replayed`] for a key used before with the same request.
    ///
    /// # Errors
    ///
    /// `create`'s error, or [`IdempotencyError`] converted to `E`: `KeyReused` for a key used before with a different
    /// request, or `Unexpected`.
    pub async fn run<T, E: From<IdempotencyError>>(
        &self,
        tx: &mut PgConnection,
        request: Option<&Request<T>>,
        create: impl AsyncFnOnce(&mut PgConnection) -> Result<T, E>,
    ) -> Result<Outcome<T>, E> {
        let Some(request) = request else {
            return Ok(Outcome::Created(create(tx).await?));
        };
        if let Some(replay) = self.claim(tx, &request.key).await? {
            return Ok(Outcome::Replayed(replay));
        }
        let value = create(&mut *tx).await?;
        self.complete(tx, request, &value).await?;
        Ok(Outcome::Created(value))
    }

    /// Claims `key` in `tx`, the create's transaction: inserts its row, or takes over a row of the same key older
    /// than the TTL. The row is then locked until `tx` ends, and a concurrent request with the same key waits here
    /// for it.
    ///
    /// Returns `None` if this request owns the key now and should create, or the response to replay if the key was
    /// used before with the same request.
    ///
    /// # Errors
    ///
    /// `KeyReused` for a key used before with a different request, or `Unexpected`.
    async fn claim(&self, tx: &mut PgConnection, key: &Key) -> Result<Option<Response>, IdempotencyError> {
        if repository::claim(tx, key, self.ttl).await? {
            return Ok(None);
        }
        let stored = repository::get(tx, key).await?;
        if stored.fingerprint != key.fingerprint {
            return Err(IdempotencyError::KeyReused);
        }
        // A committed row always has its response; one without is a row no create finished.
        let missing = || RepositoryError::from(sqlx::Error::Protocol("idempotency key has no response".to_owned()));
        Ok(Some(stored.response.ok_or_else(missing)?))
    }

    /// Stores the response a retry of `request`'s key replays, in `tx`, the transaction that claimed it.
    ///
    /// # Errors
    ///
    /// `Unexpected` if encoding or the update fails.
    async fn complete<T>(
        &self,
        tx: &mut PgConnection,
        request: &Request<T>,
        value: &T,
    ) -> Result<(), IdempotencyError> {
        let body = (request.encode)(value).map_err(|e| RepositoryError::from(sqlx::Error::Encode(Box::new(e))))?;
        let response = Response {
            status: request.status,
            body,
        };
        repository::complete(tx, &request.key, &response).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fingerprint_is_the_sha256_of_the_method_path_and_body() {
        assert_eq!(
            fingerprint("POST", "/api/v1/todo-lists", br#"{"name":"Groceries"}"#),
            "2cc696d6f2806d308e48e21842afcdfbac5cd80338b5484bc7e5b8aaaf9a959a"
        );
    }

    #[test]
    fn the_ids_case_doesnt_change_the_fingerprint() {
        let body = br#"{"name":"Cook dinner"}"#;
        assert_eq!(
            fingerprint(
                "POST",
                "/api/v1/todo-lists/a1b2c3d4-0000-4000-8000-00000000000f/todos",
                body
            ),
            fingerprint(
                "POST",
                "/api/v1/todo-lists/A1B2C3D4-0000-4000-8000-00000000000F/todos",
                body
            )
        );
    }

    #[test]
    fn a_reencoded_body_is_a_different_request() {
        assert_ne!(
            fingerprint("POST", "/api/v1/todo-lists", br#"{"name":"Groceries"}"#),
            fingerprint("POST", "/api/v1/todo-lists", br#"{"name": "Groceries"}"#)
        );
    }
}
