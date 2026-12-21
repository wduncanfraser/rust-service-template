//! Rewrites the generated router's rejections into the contract's Problem Details.
//!
//! The generated router checks every request against the spec before calling a handler, and rejects
//! violations with its own problem shape (`code`, and `errors` as a list of `{code, location, message}`) and
//! types under `https://openapi-to-rust.dev/problems/`. This middleware turns those into the shape every other
//! error has: the shared `type` URIs, a `detail`, an `instance`, and `errors` keyed by field.
//!
//! A request that breaks the contract (wrong type, missing field, empty name, page size out of range) is a 400.
//! 422 is kept for the services' own validation rules.

use std::collections::BTreeMap;

use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::{StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use todo_api::ProblemDetails as GeneratedProblem;

use crate::http::problem::{PROBLEM_JSON, Problem, types};

/// The generator's problem types all start with this.
const GENERATED_TYPE_PREFIX: &str = "https://openapi-to-rust.dev/problems/";
/// Generated problems are small; anything larger isn't one.
const MAX_PROBLEM_BYTES: usize = 64 * 1024;

/// Rewrites generated rejections; passes every other response through unchanged.
pub async fn rewrite_rejections(request: Request, next: Next) -> Response {
    let response = next.run(request).await;
    let is_problem = response
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|value| value.as_bytes() == PROBLEM_JSON.as_bytes());
    if !is_problem {
        return response;
    }
    let (parts, body) = response.into_parts();
    let Ok(bytes) = to_bytes(body, MAX_PROBLEM_BYTES).await else {
        return Problem::server_error().into_response();
    };
    match serde_json::from_slice::<GeneratedProblem>(&bytes) {
        Ok(generated) if generated.r#type.starts_with(GENERATED_TYPE_PREFIX) => rewrite(generated).into_response(),
        _ => Response::from_parts(parts, Body::from(bytes)),
    }
}

fn rewrite(generated: GeneratedProblem) -> Problem {
    let status = StatusCode::from_u16(generated.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    if status.is_server_error() {
        tracing::error!(code = generated.code, "the generated router failed");
        return Problem::server_error();
    }
    let (status, detail) = if status == StatusCode::UNPROCESSABLE_ENTITY {
        (
            StatusCode::BAD_REQUEST,
            "The request doesn't match the API contract".to_owned(),
        )
    } else {
        (status, generated.title)
    };
    let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for error in generated.errors {
        fields.entry(field(&error.location)).or_default().push(error.message);
    }
    Problem {
        errors: (!fields.is_empty()).then_some(fields),
        ..Problem::new(status, types::BAD_REQUEST, detail)
    }
}

/// The field a generated location names: `/body/name` → `name`, `/query/pageSize` → `pageSize`,
/// `/body/a/b` → `a.b`. A location with no field (`/body`, `/query`) names its part.
fn field(location: &str) -> String {
    let mut segments = location.trim_start_matches('/').split('/');
    let part = segments.next().unwrap_or_default();
    let rest: Vec<String> = segments.map(|s| s.replace("~1", "/").replace("~0", "~")).collect();
    if rest.is_empty() {
        part.to_owned()
    } else {
        rest.join(".")
    }
}

#[cfg(test)]
mod tests {
    use todo_api::InvalidParameter;

    use super::*;

    fn generated(status: u16, errors: &[(&str, &str)]) -> GeneratedProblem {
        GeneratedProblem {
            r#type: format!("{GENERATED_TYPE_PREFIX}validation"),
            title: "Request validation failed".to_owned(),
            status,
            code: "request_validation_failed".to_owned(),
            errors: errors
                .iter()
                .map(|(location, message)| InvalidParameter {
                    code: "x".to_owned(),
                    location: (*location).to_owned(),
                    message: (*message).to_owned(),
                })
                .collect(),
        }
    }

    #[test]
    fn schema_violations_become_400_keyed_by_field() {
        let problem = rewrite(generated(
            422,
            &[
                ("/body/name", "is required"),
                ("/query/pageSize", "is outside the allowed range"),
            ],
        ));
        assert_eq!(
            (problem.status, problem.r#type),
            (StatusCode::BAD_REQUEST, types::BAD_REQUEST)
        );
        let fields = problem.errors.expect("fields");
        assert_eq!(fields["name"], ["is required"]);
        assert_eq!(fields["pageSize"], ["is outside the allowed range"]);
    }

    #[test]
    fn other_client_errors_keep_their_status() {
        let problem = rewrite(GeneratedProblem {
            title: "Unsupported media type".to_owned(),
            ..generated(415, &[])
        });
        assert_eq!(
            (problem.status, problem.detail.as_str(), problem.errors),
            (StatusCode::UNSUPPORTED_MEDIA_TYPE, "Unsupported media type", None)
        );
    }

    #[test]
    fn generator_failures_reveal_nothing() {
        assert_eq!(rewrite(generated(500, &[])).r#type, types::SERVER_ERROR);
    }

    #[test]
    fn locations_map_to_fields() {
        assert_eq!(field("/body/name"), "name");
        assert_eq!(field("/body"), "body");
        assert_eq!(field("/body/a/b"), "a.b");
        assert_eq!(field("/path/list-id"), "list-id");
    }
}
