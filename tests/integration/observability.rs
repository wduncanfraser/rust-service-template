//! The management port's `/health/live`, `/health/ready`, `/metrics` and `/logging`, and the spans one request
//! produces.

use axum::body::Body;
use axum::http::{Method, Request};
use opentelemetry::trace::{SpanKind, TraceId, TracerProvider as _};
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider, SpanData};
use rust_service_template::app::{self, AppState};
use rust_service_template::config::Config;
use rust_service_template::telemetry::{self, LogLevel, Metrics, SpanMetricsLayer};
use serde_json::json;
use tracing_subscriber::Layer as _;
use tracing_subscriber::layer::SubscriberExt as _;

use crate::support::{Test, TestContext, tests, user};

pub fn tests() -> Vec<Test> {
    tests! {
        health: [reports_its_dependencies, starts_while_dependencies_are_down],
        management: [is_apart_from_the_api, changes_the_log_level],
        metrics: [cover_http_database_and_pool],
        tracing: [requests_trace_their_dependencies, incoming_trace_context_is_continued],
    }
}

async fn reports_its_dependencies(cx: TestContext) {
    let client = cx.management();
    let live = client.get("/health/live").await;
    assert_eq!(live.status, 200, "{live:?}");
    assert_eq!(live.body, json!({"status": "up"}));
    // Probes use /health/live and /health/ready.
    assert_eq!(client.get("/health").await.status, 404);

    let response = client.get("/health/ready").await;
    assert_eq!(response.status, 200, "{response:?}");
    assert_eq!(
        response.body,
        json!({"status": "up", "details": {
            "postgres": {"status": "up"},
            "redis": {"status": "up"},
            "openfga": {"status": "up"},
        }})
    );
}

async fn is_apart_from_the_api(cx: TestContext) {
    // The API port serves neither the probes nor the metrics, so exposing it never exposes them.
    let api = cx.signed_in(&user()).await;
    for path in ["/health/live", "/health/ready", "/metrics", "/logging"] {
        assert_eq!(api.get(path).await.status, 404, "{path}");
        // Without a session, the session check answers first.
        assert_eq!(cx.anonymous().get(path).await.status, 401, "{path}");
    }
    // Nor does the management port serve the API.
    let management = cx.management();
    assert_eq!(management.get("/api/v1/todo-lists").await.status, 404);
    assert_eq!(management.get("/login").await.status, 404);
}

async fn changes_the_log_level(cx: TestContext) {
    let management = cx.management();
    let response = management.get("/logging").await;
    assert_eq!(response.status, 200, "{response:?}");
    assert_eq!(response.body, json!({"level": "info"}));

    let response = management
        .send(Method::PUT, "/logging", Some(json!({"level": "info,sqlx=debug"})))
        .await;
    assert_eq!(response.status, 200, "{response:?}");
    assert_eq!(response.body, json!({"level": "sqlx=debug,info"}));

    // Directives that don't parse change nothing.
    let response = management
        .send(Method::PUT, "/logging", Some(json!({"level": "not a [directive"})))
        .await;
    assert_eq!(response.status, 400, "{response:?}");
    assert_eq!(
        management.get("/logging").await.body,
        json!({"level": "sqlx=debug,info"})
    );
}

async fn starts_while_dependencies_are_down(cx: TestContext) {
    // Nothing listens on port 1. Each dependency is connected on first use, so startup succeeds anyway.
    let config = Config::from_lookup(|name| {
        match name {
            "AUTHENTICATION_OAUTH_CLIENTID" | "AUTHENTICATION_OAUTH_CLIENTSECRET" => "x",
            "AUTHENTICATION_SESSIONSIGNINGKEY" => crate::http_support::SIGNING_KEY,
            "AUTHENTICATION_SESSIONCOOKIENAME" => crate::http_support::COOKIE_NAME,
            "DATABASE_URL" => "postgres://127.0.0.1:1/todo?connect_timeout=1",
            "REDIS_HOST" | "OPENFGA_STORENAME" => "127.0.0.1",
            "REDIS_PORT" => "1",
            "OPENFGA_APIURL" => "http://127.0.0.1:1",
            _ => return None,
        }
        .to_owned()
        .into()
    })
    .expect("config");
    let state = AppState::new(&config, Metrics::prometheus_only())
        .expect("startup doesn't wait for Postgres, Redis or OpenFGA");
    let mut management = cx.management();
    let (log_level, _filter) = LogLevel::new("info");
    management.app = app::management_router(state.monitoring.clone(), log_level);
    let mut client = cx.anonymous();
    client.app = app::router(state);
    let live = management.get("/health/live").await;
    assert_eq!(
        live.status, 200,
        "live: an outage doesn't get the service restarted: {live:?}"
    );
    let response = management.get("/health/ready").await;
    assert_eq!(response.status, 503, "not ready until they answer: {response:?}");
    for name in ["postgres", "redis", "openfga"] {
        assert_eq!(response.body["details"][name]["status"], "down", "{name}: {response:?}");
    }

    // A session can't be checked while Redis is down: that's an outage (a 500), not a signed-out user (a 401).
    let client = client.with_cookie(crate::http_support::signed_cookie("some-session"));
    let response = client.get("/api/v1/todo-lists").await;
    response.assert_problem(500, "server-error");

    // Nor can the session be deleted. The user may still be signed in, so that's a 500 too, but the cookie goes.
    let response = client.send(axum::http::Method::POST, "/logout", None).await;
    response.assert_problem(500, "server-error");
    assert!(
        response
            .set_cookie(crate::http_support::COOKIE_NAME)
            .expect("cleared")
            .contains("Max-Age=0"),
        "{response:?}"
    );
}

async fn cover_http_database_and_pool(cx: TestContext) {
    let metrics = Metrics::prometheus_only();
    // The database metrics come from spans: capture this thread's (the request runs on it), not other tests'.
    let _subscriber =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(SpanMetricsLayer::new(metrics.meter())));

    let mut client = cx.signed_in(&user()).await;
    client.app = cx.app_with_metrics(metrics.clone());
    assert_eq!(client.get("/api/v1/todos").await.status, 200);
    client.get("/no-such-path").await;

    let response = cx.management_with(metrics, cx.pool.clone()).get("/metrics").await;
    assert_eq!(response.status, 200);
    let body = String::from_utf8(response.raw.clone()).expect("UTF-8");
    let series = |name: &str, labels: &[&str]| {
        body.lines()
            .filter(|line| line.starts_with(&format!("{name}{{")))
            .any(|line| labels.iter().all(|label| line.contains(label)))
    };
    let cases: &[(&str, &[&str])] = &[
        (
            "http_server_request_duration_seconds_bucket",
            &[
                r#"http_request_method="GET""#,
                r#"http_response_status_code="200""#,
                r#"http_route="/api/v1/todos""#,
            ],
        ),
        (
            "db_client_operation_duration_seconds_count",
            &[
                r#"db_system_name="postgresql""#,
                r#"db_operation_name="SELECT""#,
                r#"db_collection_name="todo""#,
            ],
        ),
        (
            "db_client_operation_duration_seconds_count",
            &[r#"db_system_name="redis""#, r#"db_operation_name="GET""#],
        ),
        ("db_client_connection_count", &[r#"db_client_connection_state="idle""#]),
        (
            "db_client_connection_max",
            &[r#"db_client_connection_pool_name="postgres""#],
        ),
    ];
    for (name, labels) in cases {
        assert!(series(name, labels), "missing {name} {labels:?}:\n{body}");
    }
    assert!(body.contains("# HELP http_server_request_duration_seconds Duration of HTTP server requests."));
    // An unmatched path has no route label, so unknown paths can't grow the metric's cardinality.
    let unmatched = body
        .lines()
        .filter(|line| line.starts_with("http_server_request_duration_seconds_count{"))
        .find(|line| line.contains(r#"http_response_status_code="404""#))
        .expect("the 404 is counted");
    assert!(!unmatched.contains("http_route"), "{unmatched}");
}

/// Installs a global subscriber that records nothing but tells tracing every span and event site is "sometimes"
/// wanted. Call it before any test runs.
///
/// Telemetry tests install their subscriber for their own thread (`set_default`) while other tests run in parallel
/// without one. tracing caches, per site, whether any subscriber wants it, computed when the site is first reached.
/// If another test installs a subscriber while that computation is in flight, the stale result ("never") can be
/// stored after the update, and the site then stays disabled for the rest of the run, so a test misses its spans.
/// With this subscriber in the mix a site's cached interest is never "never": each span asks the current thread's
/// subscriber whether it's enabled.
pub fn install_interest_floor() {
    tracing::subscriber::set_global_default(InterestFloor).expect("no global subscriber is installed yet");
}

struct InterestFloor;

impl tracing::Subscriber for InterestFloor {
    fn register_callsite(&self, _: &'static tracing::Metadata<'static>) -> tracing::subscriber::Interest {
        tracing::subscriber::Interest::sometimes()
    }

    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        false
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, _: &tracing::Event<'_>) {}

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

/// Records this thread's spans in memory while the returned guard lives.
fn record_spans() -> (InMemorySpanExporter, tracing::subscriber::DefaultGuard) {
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let layer = tracing_opentelemetry::layer()
        .with_tracer(provider.tracer("test"))
        .with_filter(telemetry::span_filter());
    let guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(layer));
    (exporter, guard)
}

fn named<'a>(spans: &'a [SpanData], name: &str) -> Vec<&'a SpanData> {
    spans.iter().filter(|span| span.name == name).collect()
}

fn attribute(span: &SpanData, key: &str) -> Option<String> {
    span.attributes
        .iter()
        .find(|kv| kv.key.as_str() == key)
        .map(|kv| kv.value.to_string())
}

async fn requests_trace_their_dependencies(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let (exporter, _guard) = record_spans();
    assert_eq!(client.get("/api/v1/todo-lists").await.status, 200);
    assert_eq!(client.get("/api/v1/todo-lists").await.status, 200);
    let spans = exporter.get_finished_spans().expect("spans");

    let servers = named(&spans, "GET /api/v1/todo-lists");
    assert_eq!(
        servers.len(),
        2,
        "one server span per request, named by route: {spans:#?}"
    );
    let trace = servers[0].span_context.trace_id();
    assert_ne!(
        trace,
        servers[1].span_context.trace_id(),
        "each request is its own trace"
    );
    assert_eq!(servers[0].span_kind, SpanKind::Server);
    assert_eq!(
        attribute(servers[0], "http.route").as_deref(),
        Some("/api/v1/todo-lists")
    );
    assert_eq!(
        attribute(servers[0], "http.response.status_code").as_deref(),
        Some("200")
    );
    assert!(attribute(servers[0], "request_id").is_some_and(|id| id.len() == 32));

    let in_trace: Vec<&SpanData> = spans.iter().filter(|s| s.span_context.trace_id() == trace).collect();
    let has = |predicate: &dyn Fn(&SpanData) -> bool| in_trace.iter().any(|span| predicate(span));
    assert!(
        has(&|s| s.name == "openfga.listObjects" && s.span_kind == SpanKind::Client),
        "OpenFGA: {in_trace:#?}"
    );
    assert!(
        has(&|s| attribute(s, "db.system.name").as_deref() == Some("postgresql")),
        "Postgres: {in_trace:#?}"
    );
    assert!(
        has(&|s| s.name == "GET" && attribute(s, "db.system.name").as_deref() == Some("redis")),
        "Redis"
    );
    assert!(
        in_trace
            .iter()
            .filter(|s| s.span_kind != SpanKind::Server)
            .all(|s| s.parent_span_id != opentelemetry::trace::SpanId::INVALID),
        "every dependency span has a parent"
    );
}

async fn incoming_trace_context_is_continued(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let (exporter, _guard) = record_spans();
    let trace = "4bf92f3577b34da6a3ce929d0e0e4736";
    let request = Request::get("/api/v1/todos")
        .header("traceparent", format!("00-{trace}-00f067aa0ba902b7-01"))
        .body(Body::empty())
        .expect("request");
    assert_eq!(client.request(request).await.status, 200);

    let spans = exporter.get_finished_spans().expect("spans");
    let server = named(&spans, "GET /api/v1/todos");
    assert_eq!(server.len(), 1, "{spans:#?}");
    assert_eq!(
        server[0].span_context.trace_id(),
        TraceId::from_hex(trace).expect("hex")
    );
    assert_eq!(server[0].parent_span_id.to_string(), "00f067aa0ba902b7");
}
