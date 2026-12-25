//! Middleware around every route: request ids, access logging and panic recovery.

use std::any::Any;
use std::backtrace::Backtrace;
use std::panic::PanicHookInfo;
use std::time::Instant;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderName, HeaderValue, header};
use axum::middleware::{Next, from_fn};
use axum::response::{IntoResponse, Response};
use http_body_util::{BodyExt, LengthLimitError, Limited};
use tower_http::catch_panic::CatchPanicLayer;

use crate::core::validation::Code;
use crate::http::problem::{Problem, Source};
use crate::telemetry::http::{CLIENT_CLOSED_REQUEST, IfDropped};

/// Carries the request id in both directions.
pub const REQUEST_ID_HEADER: HeaderName = HeaderName::from_static("x-request-id");
/// Generated ids are 16 random bytes in hex: 32 characters.
const REQUEST_ID_BYTES: usize = 16;
/// The longest request id accepted from a client.
const MAX_REQUEST_ID_LENGTH: usize = 128;

tokio::task_local! {
    static REQUEST_ID: String;
}

/// The current request's id, inside [`request_id`].
#[must_use]
pub fn current_request_id() -> Option<String> {
    REQUEST_ID.try_with(Clone::clone).ok()
}

/// Reuses a well-formed incoming `X-Request-Id` or generates one, makes it available to the rest of the request
/// ([`current_request_id`]), and echoes it in the response. It's recorded on the request's server span
/// ([`crate::telemetry::http::trace`]), so every log line written during the request carries it.
pub async fn request_id(request: Request, next: Next) -> Response {
    let id = request
        .headers()
        .get(&REQUEST_ID_HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|id| is_valid_request_id(id))
        .map_or_else(new_request_id, str::to_owned);
    tracing::Span::current().record("request_id", id.as_str());
    let mut response = REQUEST_ID.scope(id.clone(), next.run(request)).await;
    if let Ok(value) = HeaderValue::from_str(&id) {
        response.headers_mut().insert(REQUEST_ID_HEADER, value);
    }
    response
}

/// Bounds what a client may supply, so ids are safe to log and echo back: 1 to 128 of `A-Z a-z 0-9 . _ + / = -`.
/// `+/=` keep base64 ids from proxies.
fn is_valid_request_id(id: &str) -> bool {
    (1..=MAX_REQUEST_ID_LENGTH).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'/' | b'=' | b'-'))
}

fn new_request_id() -> String {
    let mut bytes = [0u8; REQUEST_ID_BYTES];
    getrandom::fill(&mut bytes).expect("the OS random number generator is available");
    hex::encode(bytes)
}

/// Caps a request body at `max_bytes`: a larger one is a 413, whether or not it declares its length. The body
/// is read here, so the layers after this one see it buffered.
pub async fn limit_body(State(max_bytes): State<usize>, request: Request, next: Next) -> Response {
    let declared = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok());
    if declared.is_some_and(|length| length > max_bytes) {
        return Problem::body_too_large().into_response();
    }
    let (parts, body) = request.into_parts();
    match Limited::new(body, max_bytes).collect().await {
        Ok(collected) => {
            next.run(Request::from_parts(parts, Body::from(collected.to_bytes())))
                .await
        }
        Err(error) if error.is::<LengthLimitError>() => Problem::body_too_large().into_response(),
        Err(_) => Problem::violation(Source::Pointer(String::new()), Code::RequestDeserializationError).into_response(),
    }
}

/// Logs one line per request once it completes, or once its client goes away first (status
/// [`CLIENT_CLOSED_REQUEST`]).
pub async fn access_log(request: Request, next: Next) -> Response {
    let start = Instant::now();
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let gone = IfDropped::new(|| {
        tracing::info!(
            method = %method,
            path,
            status = CLIENT_CLOSED_REQUEST,
            duration_ms = start.elapsed().as_secs_f64() * 1000.0,
            "request"
        );
    });
    let response = next.run(request).await;
    gone.disarm();
    tracing::info!(
        method = %method,
        path,
        status = response.status().as_u16(),
        duration_ms = start.elapsed().as_secs_f64() * 1000.0,
        "request"
    );
    response
}

/// Wraps `router` in the access log, with panic recovery inside it: a handler that panics is answered with a 500
/// Problem Details, and logged as a request like any other.
pub fn log_and_recover(router: Router) -> Router {
    router
        .layer(CatchPanicLayer::custom(panic_response))
        .layer(from_fn(access_log))
}

/// The response after a handler panics: a 500 Problem Details, for `tower_http::catch_panic`. The panic itself is
/// logged by [`log_panic`].
#[allow(clippy::needless_pass_by_value)] // the signature `CatchPanicLayer::custom` takes
fn panic_response(_panic: Box<dyn Any + Send + 'static>) -> Response {
    Problem::server_error().into_response()
}

/// Logs every panic, in a handler, a job or anywhere else, as one error with its location and a backtrace. It runs
/// on the panicking thread, inside the current span, so a handler's panic carries its request id.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(log_panic));
}

fn log_panic(info: &PanicHookInfo<'_>) {
    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .map(ToString::to_string)
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_default();
    let location = info.location().map_or_else(String::new, ToString::to_string);
    tracing::error!(panic = message, location, backtrace = %Backtrace::force_capture(), "panicked");
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::routing::get;
    use tower::ServiceExt as _;
    use tracing::field::{Field, Visit};
    use tracing_subscriber::layer::{Context, SubscriberExt as _};

    use super::*;

    /// Collects the `status` of each access log line.
    #[derive(Clone, Default)]
    struct AccessLines(Arc<Mutex<Vec<u64>>>);

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for AccessLines {
        fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
            struct Fields {
                message: String,
                status: Option<u64>,
            }
            impl Visit for Fields {
                fn record_u64(&mut self, field: &Field, value: u64) {
                    if field.name() == "status" {
                        self.status = Some(value);
                    }
                }
                fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
                    if field.name() == "message" {
                        self.message = format!("{value:?}");
                    }
                }
            }
            let mut fields = Fields {
                message: String::new(),
                status: None,
            };
            event.record(&mut fields);
            if let (true, Some(status)) = (fields.message == "request", fields.status) {
                self.0.lock().expect("not poisoned").push(status);
            }
        }
    }

    #[tokio::test]
    async fn a_panicking_handler_is_a_logged_500() {
        let lines = AccessLines::default();
        let _guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(lines.clone()));
        let router = log_and_recover(Router::new().route("/boom", get(|| async { panic!("boom") })));

        let response = router
            .oneshot(Request::get("/boom").body(Body::empty()).expect("a valid request"))
            .await
            .expect("the router answers");

        assert_eq!(response.status(), 500);
        assert_eq!(*lines.0.lock().expect("not poisoned"), [500]);
    }

    #[test]
    fn request_ids_are_bounded() {
        assert!(is_valid_request_id("abc-123_X.y"));
        assert!(is_valid_request_id("a+b/c="));
        assert!(is_valid_request_id(&"a".repeat(128)));
        assert!(!is_valid_request_id(""));
        assert!(!is_valid_request_id(&"a".repeat(129)));
        assert!(!is_valid_request_id("has space"));
        assert!(!is_valid_request_id("new\nline"));
        assert_eq!(new_request_id().len(), 32);
    }
}
