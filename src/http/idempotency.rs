//! The HTTP side of idempotency keys: the request's fingerprint, and the response a replay sends.

use axum::body::{Body, to_bytes};
use axum::extract::{OriginalUri, Request};
use axum::middleware::Next;
use axum::response::Response;
use serde::de::DeserializeOwned;

use crate::core::idempotency::{self, Key};
use crate::http::problem::Problem;

tokio::task_local! {
    static FINGERPRINT: String;
}

/// Makes the fingerprint of a request that sends an `Idempotency-Key` available to its handler ([`request`]). Install
/// it after the body limit, which buffers the body, so reading it here costs nothing more.
pub async fn fingerprint_requests(request: Request, next: Next) -> Response {
    if !request.headers().contains_key(idempotency::HEADER) {
        return next.run(request).await;
    }
    // The full path: nested routers see it without the API prefix.
    let path = request
        .extensions()
        .get::<OriginalUri>()
        .map_or_else(|| request.uri().path().to_owned(), |uri| uri.path().to_owned());
    let method = request.method().as_str().to_owned();
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, usize::MAX).await else {
        // Without a fingerprint, `request` fails the create: it's a 500, never a create without its key.
        return next.run(Request::from_parts(parts, Body::empty())).await;
    };
    let fingerprint = idempotency::fingerprint(&method, &path, &bytes);
    let request = Request::from_parts(parts, Body::from(bytes));
    FINGERPRINT.scope(fingerprint, next.run(request)).await
}

/// The idempotency request for a create whose user sent `key` as its `Idempotency-Key`, with the fingerprint
/// [`fingerprint_requests`] made available and the 201 body `encode` renders.
///
/// # Errors
///
/// A 500 if the request has no fingerprint: the middleware isn't installed.
pub fn request<T>(
    user: &str,
    key: String,
    encode: fn(&T) -> serde_json::Result<String>,
) -> Result<idempotency::Request<T>, Problem> {
    let Ok(fingerprint) = FINGERPRINT.try_with(Clone::clone) else {
        tracing::error!("an Idempotency-Key was sent, but the request has no fingerprint");
        return Err(Problem::server_error());
    };
    Ok(idempotency::Request {
        key: Key {
            user_id: user.to_owned(),
            key,
            fingerprint,
        },
        status: 201,
        encode,
    })
}

/// The body of a replayed 201, as the contract type the handler returns. Re-encoding a body this service stored
/// gives back the same bytes.
///
/// # Errors
///
/// A 500 if the stored response isn't a 201 of `C`.
pub fn replayed<C: DeserializeOwned>(response: &idempotency::Response) -> Result<C, Problem> {
    if response.status != 201 {
        tracing::error!(status = response.status, "a stored create response isn't a 201");
        return Err(Problem::server_error());
    }
    serde_json::from_str(&response.body).map_err(|e| Problem::unexpected(&e))
}
