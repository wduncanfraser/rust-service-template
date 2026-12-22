//! Todo API service: an `axum` server built from the OpenAPI contract in `api/openapi/todo.yaml`.

pub mod app;
pub mod authn;
pub mod config;
pub mod core;
pub mod http;
pub mod telemetry;
pub mod todo;
pub mod todo_list;
