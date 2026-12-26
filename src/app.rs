//! The HTTP application: every route and the middleware around them.

use axum::Router;
use axum::http::{HeaderName, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::{from_fn, from_fn_with_state};
use axum::response::IntoResponse;
use tower_http::cors::{AllowOrigin, CorsLayer};

use std::sync::Arc;
use std::time::Duration;

use redis::aio::{ConnectionManager, ConnectionManagerConfig};

use crate::authn::{Authenticator, DiscordEndpoints, DiscordProvider, SessionStore, require_session};
use crate::config::{self, Config};
use crate::core::authorization::{DeleteTuplesJobHandler, OpenFgaAuthorizationService, OpenFgaSetupError};
use crate::core::database;
use crate::core::idempotency::{self, Idempotency};
use crate::core::jobs::Worker;
use crate::http::contract::rewrite_rejections;
use crate::http::idempotency::fingerprint_requests;
use crate::http::middleware::{limit_body, log_and_recover, request_id};
use crate::http::problem::{Problem, types};
use crate::telemetry::http::RequestMetrics;
use crate::telemetry::{self, LogLevel, Metrics, Monitoring};
use crate::todo::api::TodosHandler;
use crate::todo::service::TodoService;
use crate::todo_list::api::TodoListsHandler;
use crate::todo_list::service::TodoListService;

/// Base path of the API, from the spec's `servers` URL.
pub const API_BASE_PATH: &str = "/api/v1";

/// What the routes need.
#[derive(Debug, Clone)]
pub struct AppState {
    pub todo_lists: TodoListsHandler,
    pub todos: TodosHandler,
    pub authenticator: Authenticator,
    pub monitoring: Monitoring,
    pub cors: config::Cors,
    /// The API request body limit.
    pub max_body_bytes: usize,
    /// The background job workers, which [`Worker::start`] runs.
    pub jobs: Worker,
}

/// A dependency couldn't be set up at startup.
#[derive(Debug, thiserror::Error)]
pub enum StartupError {
    #[error("database configuration is invalid")]
    Database(#[from] sqlx::Error),
    #[error("OpenFGA configuration is invalid")]
    Authorization(#[from] OpenFgaSetupError),
    #[error("Redis configuration is invalid")]
    Redis(#[from] redis::RedisError),
    #[error("can't build the OAuth HTTP client")]
    OAuth(#[from] reqwest::Error),
}

impl AppState {
    /// Builds the services. Instruments are created from `metrics`.
    ///
    /// It doesn't wait for Postgres, Redis or OpenFGA: each is connected on first use, and `/health/ready` reports
    /// the service unready until all three answer. Call it inside the Tokio runtime, which the lazy connections use.
    ///
    /// # Errors
    ///
    /// Fails if a setting is invalid.
    pub fn new(config: &Config, metrics: Metrics) -> Result<Self, StartupError> {
        let pool = database::pool(&config.database)?;
        let openfga = OpenFgaAuthorizationService::new(&config.openfga)?;
        let authorization = Arc::new(openfga.clone());
        let redis = session_store_connection(redis::Client::open(config.redis.connection_info()?)?)?;
        let provider = DiscordProvider::new(&config.authentication.oauth, DiscordEndpoints::default())?;
        let jobs = Worker::new(
            pool.clone(),
            &config.jobs,
            metrics.meter(),
            vec![
                Arc::new(DeleteTuplesJobHandler::new(authorization.clone())),
                Arc::new(idempotency::PurgeJobHandler::new(pool.clone(), config.idempotency.ttl)),
            ],
        );
        let idempotency = Idempotency::new(config.idempotency.ttl);
        Ok(Self {
            todo_lists: TodoListsHandler::new(
                TodoListService::new(pool.clone(), authorization.clone(), idempotency.clone()),
                TodoService::new(pool.clone(), authorization.clone(), idempotency.clone()),
            ),
            todos: TodosHandler::new(TodoService::new(pool.clone(), authorization, idempotency)),
            authenticator: Authenticator::new(&config.authentication, SessionStore::new(redis.clone()), provider),
            monitoring: Monitoring::new(metrics, pool, redis, openfga),
            cors: config.cors.clone(),
            max_body_bytes: config.server.max_body_bytes,
            jobs,
        })
    }
}

/// Builds the management router: `/health/live`, `/health/ready`, `/metrics` and `/logging`, served on the management port. It has
/// none of the API's layers, so probes and scrapes aren't traced, logged or counted as requests.
pub fn management_router(monitoring: Monitoring, log_level: LogLevel) -> Router {
    telemetry::routes(monitoring).merge(telemetry::log_level_routes(log_level))
}

/// Builds the application router.
///
/// Request flow: server span and metrics → request id → access log → panic recovery → CORS → routes. Under
/// `/api/v1`: session check (401 without one) → body limit (413) → the generated router (request validation, then the
/// handler), whose rejections are rewritten into the contract's Problem Details. The probes and metrics are on
/// [`management_router`] instead.
pub fn router(state: AppState) -> Router {
    let request_metrics = RequestMetrics::new(state.monitoring.metrics().meter());
    let api = todo_api::build_router(state.todo_lists, state.todos)
        .fallback(|uri: Uri| async move { Problem::not_found(format!("No route for {}", uri.path())).into_response() })
        .method_not_allowed_fallback(|method: Method, uri: Uri| async move {
            let detail = format!("{method} isn't allowed on {}", uri.path());
            Problem::new(StatusCode::METHOD_NOT_ALLOWED, types::BAD_REQUEST, detail).into_response()
        })
        .layer(from_fn(rewrite_rejections))
        .layer(from_fn(fingerprint_requests))
        .layer(from_fn_with_state(state.max_body_bytes, limit_body))
        .layer(from_fn_with_state(state.authenticator.clone(), require_session));

    let routes = Router::new()
        .nest(API_BASE_PATH, api)
        .merge(state.authenticator.routes())
        .route_layer(from_fn(telemetry::http::record_route))
        .layer(cors(&state.cors));
    log_and_recover(routes)
        .layer(from_fn(request_id))
        .layer(from_fn_with_state(request_metrics, telemetry::http::trace))
}

/// How long a Redis connection attempt may take.
const REDIS_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a Redis command waits for its answer.
const REDIS_RESPONSE_TIMEOUT: Duration = Duration::from_secs(2);

/// The Redis connection, opened on first use, so the service starts while Redis is down. Each connect and command
/// has its own timeout; a dropped connection reconnects with retries.
///
/// # Errors
///
/// Fails if the client's settings are invalid.
pub(crate) fn session_store_connection(client: redis::Client) -> redis::RedisResult<ConnectionManager> {
    ConnectionManager::new_lazy_with_config(
        client,
        ConnectionManagerConfig::default()
            .set_connection_timeout(Some(REDIS_CONNECT_TIMEOUT))
            .set_response_timeout(Some(REDIS_RESPONSE_TIMEOUT)),
    )
}

/// Allows each configured origin.
fn cors(config: &config::Cors) -> CorsLayer {
    let origins: Vec<HeaderValue> = config
        .allowed_origins
        .iter()
        .filter_map(|origin| HeaderValue::from_str(origin).ok())
        .collect();
    // Credentials: the session is a cookie, so a cross-origin call can't authenticate without them. A request from
    // any other origin is still served, without CORS headers: the browser enforces CORS, and a non-browser client
    // that sends Origin isn't refused.
    CorsLayer::new()
        .allow_origin(AllowOrigin::list(origins))
        .allow_credentials(true)
        .allow_methods([Method::GET, Method::HEAD, Method::POST, Method::PUT, Method::DELETE])
        .allow_headers([
            header::CONTENT_TYPE,
            header::AUTHORIZATION,
            header::IF_MATCH,
            HeaderName::from_static("idempotency-key"),
            HeaderName::from_static("x-request-id"),
        ])
        // The version for the next If-Match, and the id to quote in a report.
        .expose_headers([header::ETAG, HeaderName::from_static("x-request-id")])
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::body::Body;
    use axum::http::Request;
    use axum::routing::get;
    use tower::ServiceExt as _;

    use super::*;

    #[tokio::test]
    async fn with_no_origins_configured_no_origin_gets_cors_headers() {
        let app = Router::new()
            .route("/", get(|| async { "ok" }))
            .layer(cors(&config::Cors {
                allowed_origins: Vec::new(),
            }));
        let request = Request::get("/")
            .header(header::ORIGIN, "http://localhost:5173")
            .body(Body::empty())
            .expect("request");
        let response = app.oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        // tower-http sends Access-Control-Allow-Credentials on every response; without an allowed origin the browser
        // ignores it.
        assert!(!response.headers().contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
    }
}
