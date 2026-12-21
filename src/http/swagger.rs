//! Swagger UI for the bundled spec, at `/swagger`.

use axum::Router;
use axum::http::header;
use axum::response::{Html, IntoResponse};
use axum::routing::get;

/// The bundled spec, served to the UI.
const SPEC: &str = include_str!("../../api/openapi/todo.yaml");

const PAGE: &str = r##"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Todo API</title>
  <link rel="stylesheet" href="https://unpkg.com/swagger-ui-dist@5/swagger-ui.css">
</head>
<body>
  <div id="swagger-ui"></div>
  <script src="https://unpkg.com/swagger-ui-dist@5/swagger-ui-bundle.js"></script>
  <script>window.ui = SwaggerUIBundle({ url: "/swagger/todo.yaml", dom_id: "#swagger-ui" });</script>
</body>
</html>"##;

/// `GET /swagger` and `GET /swagger/todo.yaml`.
pub fn routes() -> Router {
    Router::new().route("/swagger", get(|| async { Html(PAGE) })).route(
        "/swagger/todo.yaml",
        get(|| async { ([(header::CONTENT_TYPE, "application/yaml")], SPEC).into_response() }),
    )
}
