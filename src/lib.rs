//! Todo API service: an `axum` server built from the OpenAPI contract in `api/openapi/todo.yaml`.

mod api;
pub mod app;
pub mod config;
pub mod core;
pub mod todo;
pub mod todo_list;
