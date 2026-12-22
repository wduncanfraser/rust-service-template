//! RFC 9457 Problem Details: every error response the service writes.

use std::collections::BTreeMap;

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use todo_api::types::{ApiProblem, ApiProblemErrors};

use crate::core::authorization::{Forbidden, Resource};
use crate::core::error::ErrorChain;
use crate::core::validation::ValidationErrors;
use crate::http::middleware::current_request_id;

/// Problem `type` URIs, shared by every code path that builds them, so a category always reads the same.
pub mod types {
    pub const UNAUTHORIZED: &str = "https://example.com/errors/unauthorized";
    pub const NOT_FOUND: &str = "https://example.com/errors/not-found";
    pub const FORBIDDEN: &str = "https://example.com/errors/forbidden";
    pub const VALIDATION_FAILED: &str = "https://example.com/errors/unprocessable-entity";
    pub const BAD_REQUEST: &str = "https://example.com/errors/bad-request";
    pub const SERVER_ERROR: &str = "https://example.com/errors/server-error";
    pub const BAD_GATEWAY: &str = "https://example.com/errors/bad-gateway";
}

/// Fixed details, for categories where every call site uses the same text. Categories whose detail varies (not
/// found names the id; bad request says what was wrong) have none.
pub mod messages {
    pub const UNAUTHORIZED: &str = "Authentication failed, please try again";
    pub const AUTHENTICATION_REQUIRED: &str = "Authentication required";
    pub const VALIDATION_FAILED: &str = "Request validation failed";
    pub const SERVER_ERROR: &str = "Unhandled error, please try again later";
    pub const PROVIDER_UNAVAILABLE: &str = "Sign-in provider unavailable, please try again later";
    pub const BODY_TOO_LARGE: &str = "Request body too large";
    pub const MALFORMED_REQUEST: &str = "Malformed request";
}

/// The Problem Details media type.
pub const PROBLEM_JSON: &str = "application/problem+json";

/// An error response. `title` comes from the status and `instance` from the request id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub status: StatusCode,
    pub r#type: &'static str,
    pub detail: String,
    /// Field-level messages, keyed by field path.
    pub errors: Option<BTreeMap<String, Vec<String>>>,
}

impl Problem {
    #[must_use]
    pub fn new(status: StatusCode, r#type: &'static str, detail: impl Into<String>) -> Self {
        Self {
            status,
            r#type,
            detail: detail.into(),
            errors: None,
        }
    }

    #[must_use]
    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, types::NOT_FOUND, detail)
    }

    #[must_use]
    pub fn forbidden(forbidden: &Forbidden) -> Self {
        let id = match forbidden.resource {
            Resource::TodoList(id) => format!("listId={id}"),
            Resource::Todo { id, .. } => format!("todoId={id}"),
        };
        let detail = format!("Forbidden: missing '{}' on {id}", forbidden.permission.relation());
        Self::new(StatusCode::FORBIDDEN, types::FORBIDDEN, detail)
    }

    #[must_use]
    pub fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, types::UNAUTHORIZED, messages::UNAUTHORIZED)
    }

    /// The 401 for a request without a valid session.
    #[must_use]
    pub fn authentication_required() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            types::UNAUTHORIZED,
            messages::AUTHENTICATION_REQUIRED,
        )
    }

    /// The 502 for an identity provider that failed or couldn't be reached: not the user's fault, so not a 401.
    #[must_use]
    pub fn provider_unavailable() -> Self {
        Self::new(
            StatusCode::BAD_GATEWAY,
            types::BAD_GATEWAY,
            messages::PROVIDER_UNAVAILABLE,
        )
    }

    /// The 413 for a request body over the configured limit.
    #[must_use]
    pub fn body_too_large() -> Self {
        Self::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            types::BAD_REQUEST,
            messages::BODY_TOO_LARGE,
        )
    }

    #[must_use]
    pub fn bad_request(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, types::BAD_REQUEST, detail)
    }

    #[must_use]
    pub fn validation_failed(errors: &ValidationErrors) -> Self {
        let fields = errors
            .by_field()
            .into_iter()
            .map(|(path, messages)| (path.to_owned(), messages.into_iter().map(str::to_owned).collect()))
            .collect();
        Self {
            errors: Some(fields),
            ..Self::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                types::VALIDATION_FAILED,
                messages::VALIDATION_FAILED,
            )
        }
    }

    /// A 500 that reveals nothing. Log the cause before returning it.
    #[must_use]
    pub fn server_error() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            types::SERVER_ERROR,
            messages::SERVER_ERROR,
        )
    }

    /// Logs `error` and returns a 500.
    pub fn unexpected(error: &(dyn std::error::Error + 'static)) -> Self {
        tracing::error!(error = %ErrorChain(error), "unhandled error");
        Self::server_error()
    }

    /// The response body.
    #[must_use]
    pub fn into_body(self) -> ApiProblem {
        ApiProblem {
            r#type: self.r#type.to_owned(),
            title: self.status.canonical_reason().unwrap_or_default().to_owned(),
            status: i64::from(self.status.as_u16()),
            detail: self.detail,
            instance: instance(),
            errors: self.errors.map(|fields| ApiProblemErrors {
                additional_properties: fields,
            }),
        }
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let status = self.status;
        let mut response = (status, axum::Json(self.into_body())).into_response();
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(PROBLEM_JSON));
        response
    }
}

/// Identifies this occurrence: the request id. Outside a request (never, for responses) `about:blank`.
fn instance() -> String {
    current_request_id().map_or_else(|| "about:blank".to_owned(), |id| format!("urn:request:{id}"))
}

/// Every generated response enum has a `Default(StatusCode, ApiProblem)` variant, which takes any status: a
/// [`Problem`] converts into it.
macro_rules! problem_into_response {
    ($($response:ty),+ $(,)?) => {
        $(impl From<Problem> for $response {
            fn from(problem: Problem) -> Self {
                Self::Default(problem.status, problem.into_body())
            }
        })+
    };
}

problem_into_response!(
    todo_api::ListTodoListsServerResponse,
    todo_api::CreateTodoListResponse,
    todo_api::GetTodoListResponse,
    todo_api::UpdateTodoListResponse,
    todo_api::DeleteTodoListResponse,
    todo_api::ListTodosInListServerResponse,
    todo_api::CreateTodoInListResponse,
    todo_api::GetTodoInListResponse,
    todo_api::UpdateTodoInListResponse,
    todo_api::DeleteTodoInListResponse,
    todo_api::ListTodosServerResponse,
);

/// The 404 detail for a todo list.
#[must_use]
pub fn todo_list_not_found(id: &dyn std::fmt::Display) -> String {
    format!("Todo list not found: listId={id}")
}

/// The 404 detail for a todo.
#[must_use]
pub fn todo_not_found(id: &dyn std::fmt::Display) -> String {
    format!("Todo not found: todoId={id}")
}

/// The length of the hyphenated UUID form (8-4-4-4-12), the only one a path id may take.
const CANONICAL_UUID_LENGTH: usize = 36;

/// Parses a path id. Only the canonical hyphenated form (any case) is accepted, so each resource has one URL;
/// the braced, URN and unhyphenated forms `Uuid::parse_str` also takes are refused. A malformed id can't name
/// an existing resource, so it's the caller's 404, not a 400.
///
/// # Errors
///
/// The 404 built by `not_found` from the raw id.
pub fn parse_id(raw: &str, not_found: fn(&dyn std::fmt::Display) -> String) -> Result<uuid::Uuid, Problem> {
    uuid::Uuid::parse_str(raw)
        .ok()
        .filter(|_| raw.len() == CANONICAL_UUID_LENGTH)
        .ok_or_else(|| Problem::not_found(not_found(&raw)))
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::core::authorization::Permission;

    #[test]
    fn forbidden_names_the_permission_and_resource() {
        let id = Uuid::nil();
        let problem = Problem::forbidden(&Forbidden {
            resource: Resource::TodoList(id),
            permission: Permission::CanWrite,
        });
        assert_eq!(problem.status, StatusCode::FORBIDDEN);
        assert_eq!(problem.detail, format!("Forbidden: missing 'can_write' on listId={id}"));
    }

    #[test]
    fn body_has_title_from_status() {
        let body = Problem::not_found("gone").into_body();
        assert_eq!(
            (body.title.as_str(), body.status, body.r#type.as_str()),
            ("Not Found", 404, types::NOT_FOUND)
        );
    }

    #[test]
    fn malformed_ids_are_not_found() {
        let problem = parse_id("nope", todo_list_not_found).expect_err("malformed");
        assert_eq!(
            (problem.status, problem.detail.as_str()),
            (StatusCode::NOT_FOUND, "Todo list not found: listId=nope")
        );
    }
}
