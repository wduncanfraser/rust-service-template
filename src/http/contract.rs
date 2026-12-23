//! Rewrites the generated router's rejections into the contract's Problem Details.
//!
//! The generated router checks every request against the spec before calling a handler, and rejects
//! violations with its own problem shape (`code`, and `errors` as a list of `{code, location, message}`) and
//! types under `https://openapi-to-rust.dev/problems/`. This middleware turns those into the shape every other
//! error has: the shared `type` URIs, a `detail`, an `instance`, and `errors` as the contract's error items.
//!
//! A request that breaks the contract (wrong type, missing field, empty name, page size out of range) is a 400.
//! 422 is kept for the services' own validation rules. Each item's code and detail are the service's own, chosen
//! by the violation's code, so the generator's wording never reaches the API.

use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::{StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use todo_api::ProblemDetails as GeneratedProblem;

use crate::core::validation::Code;
use crate::http::problem::{ErrorItem, PROBLEM_JSON, Problem, Source, messages, types};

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
    match status {
        _ if status.is_server_error() => {
            tracing::error!(code = generated.code, "the generated router failed");
            Problem::server_error()
        }
        StatusCode::UNSUPPORTED_MEDIA_TYPE => {
            Problem::new(status, types::BAD_REQUEST, messages::UNSUPPORTED_MEDIA_TYPE)
        }
        StatusCode::PAYLOAD_TOO_LARGE => Problem::body_too_large(),
        _ => {
            // A schema violation (422), or a body or parameter that can't be parsed (400). A body that isn't JSON
            // comes without errors.
            let mut items: Vec<ErrorItem> = generated
                .errors
                .into_iter()
                .map(|error| ErrorItem::contract(source(&error.location), code(&error.code)))
                .collect();
            if items.is_empty() {
                items.push(ErrorItem::contract(
                    Source::Pointer(String::new()),
                    Code::RequestDeserializationError,
                ));
            }
            Problem::contract_violation(items)
        }
    }
}

/// The error code for a generated violation code (the JSON Schema keyword, in snake case).
fn code(generated: &str) -> Code {
    match generated {
        "required" => Code::FieldRequired,
        "type" | "format" | "pattern" | "malformed" => Code::InvalidFormat,
        "min_length" | "max_length" | "min_items" | "max_items" => Code::InvalidSize,
        "minimum" | "exclusive_minimum" => Code::ValueTooSmall,
        "maximum" | "exclusive_maximum" => Code::ValueTooLarge,
        _ => Code::GenericValidationError,
    }
}

/// The source a generated location names. `/body/name` is the pointer `/name` and `/body` the whole body;
/// `/query/pageSize` and `/path/list-id` are parameters and `/header/X` a header. A query string the router
/// couldn't parse (`/query`) names no parameter, so it's the request.
fn source(location: &str) -> Source {
    let (part, rest) = location
        .trim_start_matches('/')
        .split_once('/')
        .unwrap_or((location.trim_start_matches('/'), ""));
    let unescaped = || rest.replace("~1", "/").replace("~0", "~");
    match part {
        // The generated location is already a pointer into the body.
        "body" if rest.is_empty() => Source::Pointer(String::new()),
        "body" => Source::Pointer(format!("/{rest}")),
        "query" | "path" if !rest.is_empty() => Source::Parameter(unescaped()),
        "header" if !rest.is_empty() => Source::Header(unescaped()),
        _ => Source::Request,
    }
}

#[cfg(test)]
mod tests {
    use todo_api::InvalidParameter;

    use super::*;

    fn generated(status: u16, errors: &[(&str, &str)]) -> GeneratedProblem {
        // (location, code)
        GeneratedProblem {
            r#type: format!("{GENERATED_TYPE_PREFIX}validation"),
            title: "Request validation failed".to_owned(),
            status,
            code: "request_validation_failed".to_owned(),
            errors: errors
                .iter()
                .map(|(location, code)| InvalidParameter {
                    code: (*code).to_owned(),
                    location: (*location).to_owned(),
                    message: "the generator's wording".to_owned(),
                })
                .collect(),
        }
    }

    #[test]
    fn schema_violations_become_400_with_the_services_codes() {
        let problem = rewrite(generated(
            422,
            &[
                ("/body/name", "required"),
                ("/query/pageSize", "maximum"),
                ("/body/x", "new_keyword"),
            ],
        ));
        assert_eq!(
            (problem.status, problem.r#type, problem.detail.as_str()),
            (
                StatusCode::BAD_REQUEST,
                types::BAD_REQUEST,
                messages::CONTRACT_VIOLATION
            )
        );
        assert_eq!(
            problem.errors.expect("items"),
            [
                ErrorItem::contract(Source::Pointer("/name".to_owned()), Code::FieldRequired),
                ErrorItem::contract(Source::Parameter("pageSize".to_owned()), Code::ValueTooLarge),
                ErrorItem::contract(Source::Pointer("/x".to_owned()), Code::GenericValidationError),
            ]
        );
    }

    #[test]
    fn a_body_that_isnt_json_is_the_whole_body() {
        let problem = rewrite(generated(400, &[]));
        assert_eq!(
            problem.errors.expect("items"),
            [ErrorItem::contract(
                Source::Pointer(String::new()),
                Code::RequestDeserializationError
            )]
        );
    }

    #[test]
    fn other_client_errors_keep_their_status() {
        let problem = rewrite(GeneratedProblem {
            title: "the generator's title".to_owned(),
            ..generated(415, &[])
        });
        assert_eq!(
            (problem.status, problem.detail.as_str(), problem.errors),
            (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                messages::UNSUPPORTED_MEDIA_TYPE,
                None
            )
        );
    }

    #[test]
    fn generator_failures_reveal_nothing() {
        assert_eq!(rewrite(generated(500, &[])).r#type, types::SERVER_ERROR);
    }

    #[test]
    fn locations_map_to_sources() {
        assert_eq!(source("/body/name"), Source::Pointer("/name".to_owned()));
        assert_eq!(source("/body/a/b~1c"), Source::Pointer("/a/b~1c".to_owned()));
        assert_eq!(source("/body"), Source::Pointer(String::new()));
        assert_eq!(source("/query/pageSize"), Source::Parameter("pageSize".to_owned()));
        assert_eq!(source("/path/list-id"), Source::Parameter("list-id".to_owned()));
        assert_eq!(source("/header/X-Id"), Source::Header("X-Id".to_owned()));
        assert_eq!(source("/query"), Source::Request);
    }
}
