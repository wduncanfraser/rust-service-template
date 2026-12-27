//! The log filter, changeable while the service runs: `GET /logging` and `PUT /logging` on the management port.

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::{Deserialize, Serialize};
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::{EnvFilter, Registry, reload};

/// The log filter's handle: what [`super::init`] installed, as `LOG_LEVEL` set it, until changed.
#[derive(Clone)]
pub struct LogLevel(reload::Handle<EnvFilter, Registry>);

impl std::fmt::Debug for LogLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("LogLevel").finish_non_exhaustive()
    }
}

/// The filter couldn't be read or changed.
#[derive(Debug, thiserror::Error)]
pub enum LogLevelError {
    #[error("invalid filter: {0}")]
    Invalid(#[from] tracing_subscriber::filter::ParseError),
    #[error("the logging subscriber is gone")]
    Gone(#[from] reload::Error),
}

impl LogLevel {
    /// A filter set to `directives` (as `LOG_LEVEL` takes them; invalid ones are skipped), and the layer that applies
    /// it. The handle works while the layer exists.
    #[must_use]
    pub fn new(directives: &str) -> (Self, reload::Layer<EnvFilter, Registry>) {
        let (layer, handle) = reload::Layer::new(EnvFilter::new(directives));
        (Self(handle), layer)
    }

    /// The current filter's directives, such as `info` or `info,sqlx=debug`.
    ///
    /// # Errors
    ///
    /// Fails if the layer is gone.
    pub fn current(&self) -> Result<String, LogLevelError> {
        Ok(self.0.with_current(ToString::to_string)?)
    }

    /// Replaces the filter with `directives`, and logs the change at WARN. The line is written while the more verbose
    /// of the old and new filters applies, so it shows even when the new one is `error` or `off`.
    ///
    /// # Errors
    ///
    /// Fails, changing nothing, if `directives` doesn't parse or the layer is gone.
    pub fn set(&self, directives: &str) -> Result<(), LogLevelError> {
        let filter = EnvFilter::try_new(directives)?;
        let from = self.current()?;
        let quieter = filter.max_level_hint().is_some_and(|hint| hint < LevelFilter::WARN);
        if quieter {
            tracing::warn!(%from, to = directives, "log level changed");
        }
        self.0.reload(filter)?;
        if !quieter {
            tracing::warn!(%from, to = directives, "log level changed");
        }
        Ok(())
    }
}

/// `GET /logging`'s answer and `PUT /logging`'s request.
#[derive(Debug, Serialize, Deserialize)]
struct Body {
    level: String,
}

/// `GET /logging` answers `{"level":"info"}`. `PUT /logging` with `{"level":"info,sqlx=debug"}` changes the filter
/// and answers the new one. A body that isn't that JSON, or directives that don't parse, are a 400 and change nothing.
/// A change is logged at WARN.
pub fn routes(level: LogLevel) -> Router {
    Router::new().route("/logging", get(current).put(set)).with_state(level)
}

async fn current(State(level): State<LogLevel>) -> Response {
    match level.current() {
        Ok(level) => axum::Json(Body { level }).into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

async fn set(State(level): State<LogLevel>, body: Bytes) -> Response {
    let Ok(Body { level: to }) = serde_json::from_slice(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            "the body must be {\"level\": \"<directives>\"}",
        )
            .into_response();
    };
    match level.set(&to) {
        Ok(()) => current(State(level)).await,
        Err(error @ LogLevelError::Invalid(_)) => (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    use tracing_subscriber::Layer as _;
    use tracing_subscriber::layer::SubscriberExt as _;

    use super::*;

    /// Collects what the fmt layer writes.
    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("lock").extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Captured {
        fn take(&self) -> String {
            String::from_utf8(std::mem::take(&mut *self.0.lock().expect("lock"))).expect("UTF-8")
        }
    }

    #[test]
    fn changing_the_filter_changes_what_is_logged() {
        let (level, filter) = LogLevel::new("info");
        let captured = Captured::default();
        let writer = captured.clone();
        let subscriber = tracing_subscriber::registry().with(
            tracing_subscriber::fmt::layer()
                .with_writer(move || writer.clone())
                .with_filter(filter),
        );
        tracing::subscriber::with_default(subscriber, || {
            tracing::debug!("hidden");
            assert_eq!(captured.take(), "");

            level.set("debug").expect("valid");
            assert_eq!(level.current().expect("current"), "debug");
            captured.take();
            tracing::debug!("shown");
            assert!(captured.take().contains("shown"));

            level.set("warn").expect("valid");
            captured.take();
            tracing::info!("hidden again");
            assert_eq!(captured.take(), "");
        });
    }

    #[test]
    fn a_change_is_logged_whatever_the_new_filter() {
        let (level, filter) = LogLevel::new("info");
        let captured = Captured::default();
        let writer = captured.clone();
        let subscriber = tracing_subscriber::registry().with(
            tracing_subscriber::fmt::layer()
                .with_writer(move || writer.clone())
                .with_filter(filter),
        );
        tracing::subscriber::with_default(subscriber, || {
            for to in ["off", "debug", "error", "warn"] {
                level.set(to).expect("valid");
                let logged = captured.take();
                assert!(logged.contains("log level changed"), "to {to}: {logged:?}");
            }
        });
    }

    #[test]
    fn invalid_directives_change_nothing() {
        let (level, _filter) = LogLevel::new("info");
        assert!(matches!(level.set("not a [directive"), Err(LogLevelError::Invalid(_))));
        assert_eq!(level.current().expect("current"), "info");
    }
}
