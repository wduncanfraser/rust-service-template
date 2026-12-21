//! Axum server code generated from the OpenAPI spec (`api/openapi/todo.yaml`) by openapi-to-rust.
//!
//! Don't edit `src/generated/`: change the contracts, then run `make contracts-build generate-api`.
//!
//! The spec's `ProblemDetails` schema is generated as [`types::ApiProblem`]: openapi-to-rust 0.26 defines its
//! own `ProblemDetails` for request-validation errors, which would otherwise shadow it
//! (<https://github.com/gpu-cli/openapi-to-rust/issues/140>). The JSON is the same; only the Rust name differs.

#[allow(clippy::all, clippy::pedantic, dead_code, unused)]
mod generated;

pub use generated::*;
