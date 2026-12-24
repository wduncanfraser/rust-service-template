//! `GET /health/live`, `GET /health/ready` and `GET /metrics`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use opentelemetry::KeyValue;
use opentelemetry::metrics::Meter;
use redis::aio::ConnectionManager;
use serde::Serialize;
use sqlx::PgPool;
use tokio::sync::Mutex;

use super::Metrics;
use crate::core::authorization::OpenFgaAuthorizationService;
use crate::core::error::ErrorChain;

/// How long each dependency check may take.
const CHECK_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a health result is reused, so a burst of probes can't hammer the dependencies.
const CACHE_FOR: Duration = Duration::from_secs(1);

/// What `/health/ready` checks and `/metrics` reports.
#[derive(Clone)]
pub struct Monitoring {
    metrics: Metrics,
    pool: PgPool,
    redis: ConnectionManager,
    openfga: OpenFgaAuthorizationService,
    last: Arc<Mutex<Option<(Instant, Health)>>>,
}

impl std::fmt::Debug for Monitoring {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Monitoring").finish_non_exhaustive()
    }
}

impl Monitoring {
    /// Also registers the Postgres pool's gauges, `db.client.connection.count` (by
    /// `db.client.connection.state`, `idle` or `used`) and `db.client.connection.max`, observed at each collection.
    #[must_use]
    pub fn new(metrics: Metrics, pool: PgPool, redis: ConnectionManager, openfga: OpenFgaAuthorizationService) -> Self {
        observe_pool(metrics.meter(), &pool);
        Self {
            metrics,
            pool,
            redis,
            openfga,
            last: Arc::default(),
        }
    }

    /// The meter, and the `/metrics` registry.
    #[must_use]
    pub fn metrics(&self) -> &Metrics {
        &self.metrics
    }

    /// Checks the dependencies, or reuses a result less than a second old. Concurrent callers wait for one check.
    async fn health(&self) -> Health {
        let mut last = self.last.lock().await;
        if let Some((at, health)) = last.as_ref()
            && at.elapsed() < CACHE_FOR
        {
            return health.clone();
        }
        let (postgres, redis, openfga) = tokio::join!(
            check("postgres", async {
                sqlx::query("SELECT 1").execute(&self.pool).await.map(drop)
            }),
            check("redis", async {
                redis::cmd("PING")
                    .query_async::<String>(&mut self.redis.clone())
                    .await
                    .map(drop)
            }),
            check("openfga", self.openfga.ping()),
        );
        let health = Health {
            status: if postgres.is_up() && redis.is_up() && openfga.is_up() {
                Status::Up
            } else {
                Status::Down
            },
            details: Details {
                postgres,
                redis,
                openfga,
            },
        };
        *last = Some((Instant::now(), health.clone()));
        health
    }
}

/// The `/health/ready` body. Failures are logged, never returned.
#[derive(Debug, Clone, Serialize)]
struct Health {
    status: Status,
    details: Details,
}

#[derive(Debug, Clone, Serialize)]
struct Details {
    postgres: Check,
    redis: Check,
    openfga: Check,
}

#[derive(Debug, Clone, Serialize)]
struct Check {
    status: Status,
}

impl Check {
    fn is_up(&self) -> bool {
        matches!(self.status, Status::Up)
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Up,
    Down,
}

async fn check<E: std::error::Error + 'static>(name: &str, ping: impl Future<Output = Result<(), E>>) -> Check {
    let status = match tokio::time::timeout(CHECK_TIMEOUT, ping).await {
        Ok(Ok(())) => Status::Up,
        Ok(Err(error)) => {
            tracing::warn!(check = name, error = %ErrorChain(&error), "health check failed");
            Status::Down
        }
        Err(_) => {
            tracing::warn!(check = name, timeout = ?CHECK_TIMEOUT, "health check timed out");
            Status::Down
        }
    };
    Check { status }
}

/// `GET /health/live`: 200 whenever the process answers HTTP. It checks no dependency, so an outage takes the
/// service out of rotation (readiness) instead of getting it restarted.
///
/// `GET /health/ready`: 200 when Postgres, Redis and OpenFGA all answer, else 503.
///
/// `GET /metrics`: every metric, in Prometheus text format (404 if `prometheus` isn't a metrics exporter).
pub fn routes(monitoring: Monitoring) -> Router {
    Router::new()
        .route("/health/live", get(live))
        .route("/health/ready", get(ready))
        .route("/metrics", get(metrics))
        .with_state(monitoring)
}

/// The `/health/live` body.
#[derive(Debug, Serialize)]
struct Live {
    status: Status,
}

async fn live() -> Response {
    axum::Json(Live { status: Status::Up }).into_response()
}

async fn ready(State(monitoring): State<Monitoring>) -> Response {
    let health = monitoring.health().await;
    let status = if matches!(health.status, Status::Up) {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (status, axum::Json(health)).into_response()
}

/// `/metrics`, or 404 when metrics aren't exported to Prometheus.
async fn metrics(State(monitoring): State<Monitoring>) -> Response {
    match monitoring.metrics.render() {
        Some(body) => ([(header::CONTENT_TYPE, prometheus::TEXT_FORMAT)], body).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn observe_pool(meter: &Meter, pool: &PgPool) {
    let attributes = |state: &'static str| {
        [
            KeyValue::new("db.client.connection.pool.name", "postgres"),
            KeyValue::new("db.client.connection.state", state),
        ]
    };
    let (idle, used) = (attributes("idle"), attributes("used"));
    let counted = pool.clone();
    meter
        .u64_observable_gauge("db.client.connection.count")
        .with_unit("{connection}")
        .with_description("Postgres pool connections, by state.")
        .with_callback(move |gauge| {
            let total = u64::from(counted.size());
            let idle_count = u64::try_from(counted.num_idle()).unwrap_or(u64::MAX).min(total);
            gauge.observe(idle_count, &idle);
            gauge.observe(total - idle_count, &used);
        })
        .build();
    let max = u64::from(pool.options().get_max_connections());
    let name = [KeyValue::new("db.client.connection.pool.name", "postgres")];
    meter
        .u64_observable_gauge("db.client.connection.max")
        .with_unit("{connection}")
        .with_description("The Postgres pool's maximum number of connections.")
        .with_callback(move |gauge| gauge.observe(max, &name))
        .build();
}
