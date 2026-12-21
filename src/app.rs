//! HTTP application: the generated API routes, mounted under `/api/v1`.

use axum::Router;

use crate::api::NotImplemented;

/// Base path of the API, from the spec's `servers` URL.
pub const API_BASE_PATH: &str = "/api/v1";

/// Builds the application router.
pub fn router() -> Router {
    let api = todo_api::server::router::build_router(NotImplemented, NotImplemented);
    Router::new().nest(API_BASE_PATH, api)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    async fn send(request: Request<Body>) -> (StatusCode, Option<String>, serde_json::Value) {
        let response = router().oneshot(request).await.expect("router is infallible");
        let status = response.status();
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .map(|v| v.to_str().expect("ASCII content type").to_owned());
        let bytes = response.into_body().collect().await.expect("body").to_bytes();
        let body = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, content_type, body)
    }

    #[tokio::test]
    async fn operations_answer_not_implemented_with_problem_details() {
        let request = Request::get("/api/v1/todo-lists")
            .body(Body::empty())
            .expect("valid request");
        let (status, content_type, body) = send(request).await;
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
        assert_eq!(content_type.as_deref(), Some("application/problem+json"));
        assert_eq!(body["status"], 501);
    }

    #[tokio::test]
    async fn generated_validation_runs_before_the_handler() {
        let request = Request::post("/api/v1/todo-lists")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"name":""}"#))
            .expect("valid request");
        let (status, content_type, _) = send(request).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(content_type.as_deref(), Some("application/problem+json"));
    }
}
