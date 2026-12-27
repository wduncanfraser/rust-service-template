//! Configuration from environment variables. Unset variables take the documented defaults.

use std::time::Duration;

/// Service configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub server: Server,
    pub cors: Cors,
    pub authentication: Authentication,
    pub database: Database,
    pub redis: Redis,
    pub openfga: OpenFga,
    pub jobs: Jobs,
    pub idempotency: Idempotency,
    /// `LOG_LEVEL`: minimum log level (`trace`, `debug`, `info`, `warn` or `error`). Default `INFO`.
    pub log_level: String,
}

/// HTTP server settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    /// `SERVER_PORT`: the API, sign-in and logout. Default `8080`.
    pub port: u16,
    /// `SERVER_MANAGEMENT_PORT`: `/health/live`, `/health/ready`, `/metrics` and `/logging`, apart from the API, so
    /// exposing the API port never exposes them. Default `9090`.
    pub management_port: u16,
    /// `SERVER_SHUTDOWN_TIMEOUT`: how long in-flight requests may run after a shutdown signal, as a
    /// duration such as `15s`. Default `15s`.
    pub shutdown_timeout: Duration,
    /// `SERVER_MAX_BODY_BYTES`: the largest API request body; a larger one is a 413. Default 1 MiB; at most
    /// [`MAX_BODY_BYTES_CEILING`].
    pub max_body_bytes: usize,
}

/// The generated router's own body limit (`max_body_bytes` in `api/openapi-to-rust.toml`), so the configured
/// limit is the one that applies.
pub const MAX_BODY_BYTES_CEILING: usize = 64 * 1024 * 1024;

/// Background job settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Jobs {
    /// `JOBS_WORKERS`: how many jobs this replica runs at once. `0` runs none; enqueueing still works. Default `8`.
    pub workers: usize,
    /// `JOBS_RETENTION`: how long a dead or orphaned job is kept before it's purged. Default `336h` (14 days).
    pub retention: Duration,
    /// `JOBS_POLL_INTERVAL`: how long an idle worker waits before looking for due jobs again. Default `1s`.
    pub poll_interval: Duration,
}

/// `Idempotency-Key` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Idempotency {
    /// `IDEMPOTENCY_TTL`: how long an `Idempotency-Key` is remembered; a retry after this creates again. Default
    /// `24h`.
    pub ttl: Duration,
}

/// Browser origins allowed to call the API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cors {
    /// `CORS_ALLOWEDORIGINS`: comma-separated `scheme://host[:port]` values, each allowed with credentials (the
    /// session cookie). Anything else, such as a wildcard or a path, is refused. Unset by default: no origin is
    /// allowed, which is what a service no browser calls wants.
    pub allowed_origins: Vec<String>,
}

/// Sessions and the OAuth provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authentication {
    /// `AUTHENTICATION_SESSIONCOOKIENAME`. Default `example-cookie-id`.
    pub session_cookie_name: String,
    /// `AUTHENTICATION_SESSIONSIGNINGKEY`: the hex-encoded HMAC-SHA256 key that signs session cookies. Required, and
    /// at least [`MIN_SIGNING_KEY_BYTES`] long.
    pub session_signing_key: SigningKey,
    pub oauth: OAuth,
}

/// The Discord OAuth 2.0 application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuth {
    /// `AUTHENTICATION_OAUTH_CALLBACKURL`: where Discord sends the browser back to. Session cookies are marked
    /// `Secure` when it is `https`. Default `http://localhost:8080/callback`.
    pub callback_url: String,
    /// `AUTHENTICATION_OAUTH_CLIENTID`. Required: the service won't start without it.
    pub client_id: String,
    /// `AUTHENTICATION_OAUTH_CLIENTSECRET`. Required.
    pub client_secret: Secret,
    /// `AUTHENTICATION_OAUTH_POSTLOGINREDIRECTURL`: where the browser goes after signing in. Default
    /// `http://localhost:5173`.
    pub post_login_redirect_url: String,
}

/// The Redis session store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redis {
    /// `REDIS_HOST`. Default `localhost`.
    pub host: String,
    /// `REDIS_PORT`. Default `6379`.
    pub port: u16,
    /// `REDIS_PASSWORD`. Default `valkey`.
    pub password: Secret,
}

impl Redis {
    /// What the client connects to, password included; an empty password means none. The password is passed as it is,
    /// not in a URL, where a `/`, `?` or `#` would end the address and a `%` escape would be decoded.
    ///
    /// # Errors
    ///
    /// Never in practice: the address is a host and port, with nothing to parse.
    pub fn connection_info(&self) -> redis::RedisResult<redis::ConnectionInfo> {
        use redis::IntoConnectionInfo as _;
        let mut settings = redis::RedisConnectionInfo::default();
        // An empty password means none: the client would otherwise send `AUTH ""`, which a server without one refuses.
        if !self.password.expose().is_empty() {
            settings = settings.set_password(self.password.expose());
        }
        Ok(redis::ConnectionAddr::Tcp(self.host.clone(), self.port)
            .into_connection_info()?
            .set_redis_settings(settings))
    }
}

/// Postgres connection settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Database {
    /// `DATABASE_URL`, without credentials. Default `postgres://localhost:5432/todo?sslmode=disable`.
    pub url: String,
    /// `DATABASE_USER`. Default `todo`.
    pub user: String,
    /// `DATABASE_PASSWORD`. Default `todo`.
    pub password: Secret,
    /// `DATABASE_POOLSIZE`: maximum pool connections. Default `10`.
    pub pool_size: u32,
    /// `DATABASE_ACQUIRETIMEOUT`: the longest a request or job waits for a pool connection before failing.
    /// Default `5s`.
    pub acquire_timeout: Duration,
    /// `DATABASE_STATEMENTTIMEOUT`: Postgres's `statement_timeout` on every pooled connection, a backstop against
    /// runaway queries. Default `30s`.
    pub statement_timeout: Duration,
}

/// OpenFGA settings.
///
/// Set `store_id` in any shared environment. Store names aren't unique in OpenFGA, so resolving the store by
/// `store_name` is a convenience for local development and tests, where provisioning creates exactly one `todo`
/// store; startup fails if the name matches more than one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenFga {
    /// `OPENFGA_APIURL`: OpenFGA's gRPC endpoint. Default `http://localhost:8081`.
    pub api_url: String,
    /// `OPENFGA_STORENAME`: the store to use when `OPENFGA_STOREID` is unset. Default `todo`.
    pub store_name: String,
    /// `OPENFGA_STOREID`: the store to use. Unset by default.
    pub store_id: Option<String>,
}

/// A configuration value that must not appear in logs: `Debug` prints `***`.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// The secret value.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl From<&str> for Secret {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// The shortest session signing key accepted: HMAC-SHA256's output length (RFC 2104).
pub const MIN_SIGNING_KEY_BYTES: usize = 32;

/// A session signing key: set, hex, and at least [`MIN_SIGNING_KEY_BYTES`] long.
fn signing_key(value: &str) -> Result<SigningKey, String> {
    let key = hex::decode(required(value)?).map_err(|_| "must be hex".to_owned())?;
    if key.len() < MIN_SIGNING_KEY_BYTES {
        return Err(format!(
            "must be at least {MIN_SIGNING_KEY_BYTES} bytes of hex ({} characters); generate one with openssl rand \
             -hex {MIN_SIGNING_KEY_BYTES}",
            2 * MIN_SIGNING_KEY_BYTES
        ));
    }
    Ok(SigningKey(key))
}

/// A decoded HMAC key. `Debug` prints `***`.
#[derive(Clone, PartialEq, Eq)]
pub struct SigningKey(Vec<u8>);

impl SigningKey {
    /// The key bytes.
    #[must_use]
    pub fn expose(&self) -> &[u8] {
        &self.0
    }
}

impl std::fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("***")
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("***")
    }
}

/// A variable is set to a value that can't be parsed.
#[derive(Debug, thiserror::Error)]
#[error("invalid {name}{}: {reason}", value.as_ref().map_or_default(|v| format!("={v:?}")))]
pub struct ConfigError {
    name: &'static str,
    /// The value, unless it's a secret.
    value: Option<String>,
    reason: String,
}

impl Config {
    /// Reads the configuration from the process environment.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first variable that can't be parsed.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Reads the configuration through `lookup`, which returns a variable's value if it is set.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first variable that can't be parsed.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        Ok(Self {
            server: Server {
                port: var(&lookup, "SERVER_PORT", "8080", |v| {
                    v.parse().map_err(|e| format!("{e}"))
                })?,
                management_port: var(&lookup, "SERVER_MANAGEMENT_PORT", "9090", |v| {
                    v.parse().map_err(|e| format!("{e}"))
                })?,
                shutdown_timeout: var(&lookup, "SERVER_SHUTDOWN_TIMEOUT", "15s", duration)?,
                max_body_bytes: var(&lookup, "SERVER_MAX_BODY_BYTES", "1048576", |v| {
                    v.parse().map_err(|e| format!("{e}")).and_then(|bytes| match bytes {
                        1..=MAX_BODY_BYTES_CEILING => Ok(bytes),
                        _ => Err(format!("must be between 1 and {MAX_BODY_BYTES_CEILING}")),
                    })
                })?,
            },
            cors: Cors {
                allowed_origins: var(&lookup, "CORS_ALLOWEDORIGINS", "", |v| {
                    let origins: Vec<String> = v
                        .split(',')
                        .map(str::trim)
                        .filter(|origin| !origin.is_empty())
                        .map(str::to_owned)
                        .collect();
                    if let Some(bad) = origins.iter().find(|origin| !is_origin(origin)) {
                        Err(format!(
                            "must list origins such as https://app.example.com (no wildcard or path), got {bad:?}"
                        ))
                    } else {
                        Ok(origins)
                    }
                })?,
            },
            authentication: Authentication {
                session_cookie_name: string(&lookup, "AUTHENTICATION_SESSIONCOOKIENAME", "example-cookie-id"),
                session_signing_key: secret_var(&lookup, "AUTHENTICATION_SESSIONSIGNINGKEY", "", signing_key)?,
                oauth: OAuth {
                    callback_url: string(
                        &lookup,
                        "AUTHENTICATION_OAUTH_CALLBACKURL",
                        "http://localhost:8080/callback",
                    ),
                    client_id: var(&lookup, "AUTHENTICATION_OAUTH_CLIENTID", "", required)?,
                    client_secret: secret_var(&lookup, "AUTHENTICATION_OAUTH_CLIENTSECRET", "", required)
                        .map(Secret)?,
                    post_login_redirect_url: string(
                        &lookup,
                        "AUTHENTICATION_OAUTH_POSTLOGINREDIRECTURL",
                        "http://localhost:5173",
                    ),
                },
            },
            database: Database {
                url: string(
                    &lookup,
                    "DATABASE_URL",
                    "postgres://localhost:5432/todo?sslmode=disable",
                ),
                user: string(&lookup, "DATABASE_USER", "todo"),
                password: Secret(string(&lookup, "DATABASE_PASSWORD", "todo")),
                pool_size: var(&lookup, "DATABASE_POOLSIZE", "10", |v| {
                    v.parse().map_err(|e| format!("{e}"))
                })?,
                acquire_timeout: var(&lookup, "DATABASE_ACQUIRETIMEOUT", "5s", positive_duration)?,
                statement_timeout: var(&lookup, "DATABASE_STATEMENTTIMEOUT", "30s", positive_duration)?,
            },
            redis: Redis {
                host: string(&lookup, "REDIS_HOST", "localhost"),
                port: var(&lookup, "REDIS_PORT", "6379", |v| v.parse().map_err(|e| format!("{e}")))?,
                password: Secret(string(&lookup, "REDIS_PASSWORD", "valkey")),
            },
            openfga: OpenFga {
                api_url: string(&lookup, "OPENFGA_APIURL", "http://localhost:8081"),
                store_name: string(&lookup, "OPENFGA_STORENAME", "todo"),
                store_id: lookup("OPENFGA_STOREID").filter(|id| !id.is_empty()),
            },
            jobs: Jobs {
                workers: var(&lookup, "JOBS_WORKERS", "8", |v| v.parse().map_err(|e| format!("{e}")))?,
                retention: var(&lookup, "JOBS_RETENTION", "336h", positive_duration)?,
                poll_interval: var(&lookup, "JOBS_POLL_INTERVAL", "1s", positive_duration)?,
            },
            idempotency: Idempotency {
                ttl: var(&lookup, "IDEMPOTENCY_TTL", "24h", positive_duration)?,
            },
            log_level: string(&lookup, "LOG_LEVEL", "INFO"),
        })
    }
}

/// A duration such as `15s`, `1m 30s` or `PT45S`.
fn duration(value: &str) -> Result<Duration, String> {
    value
        .parse::<jiff::SignedDuration>()
        .map_err(|e| e.to_string())
        .and_then(|d| Duration::try_from(d).map_err(|_| "must not be negative".to_owned()))
}

/// A [`duration`] greater than zero.
fn positive_duration(value: &str) -> Result<Duration, String> {
    duration(value).and_then(|d| {
        if d.is_zero() {
            Err("must be positive".to_owned())
        } else {
            Ok(d)
        }
    })
}

/// The variable `name`, or `default` when it is unset.
fn string(lookup: &impl Fn(&str) -> Option<String>, name: &str, default: &str) -> String {
    lookup(name).unwrap_or_else(|| default.to_owned())
}

/// Parses the variable `name`, or `default` when it is unset.
fn var<T>(
    lookup: &impl Fn(&str) -> Option<String>,
    name: &'static str,
    default: &str,
    parse: impl FnOnce(&str) -> Result<T, String>,
) -> Result<T, ConfigError> {
    let value = lookup(name).unwrap_or_else(|| default.to_owned());
    parse(&value).map_err(|reason| ConfigError {
        name,
        value: Some(value),
        reason,
    })
}

/// A value that must be set and not empty.
fn required(value: &str) -> Result<String, String> {
    if value.is_empty() {
        Err("must be set".to_owned())
    } else {
        Ok(value.to_owned())
    }
}

/// [`var`] for a secret: an error leaves the value out.
fn secret_var<T>(
    lookup: &impl Fn(&str) -> Option<String>,
    name: &'static str,
    default: &str,
    parse: impl FnOnce(&str) -> Result<T, String>,
) -> Result<T, ConfigError> {
    var(lookup, name, default, parse).map_err(|error| ConfigError { value: None, ..error })
}

/// Whether `value` is a scheme and a host, with an optional port: exactly what a browser sends as `Origin`.
fn is_origin(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("https://").or_else(|| value.strip_prefix("http://")) else {
        return false;
    };
    let (host, port) = rest.split_once(':').unwrap_or((rest, "1"));
    !host.is_empty()
        && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        && !port.is_empty()
        && port.chars().all(|c| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// The config from `vars`, on top of the required OAuth credentials.
    fn config(vars: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let key = "01".repeat(MIN_SIGNING_KEY_BYTES);
        let required = [
            ("AUTHENTICATION_OAUTH_CLIENTID", "client"),
            ("AUTHENTICATION_OAUTH_CLIENTSECRET", "secret"),
            ("AUTHENTICATION_SESSIONSIGNINGKEY", key.as_str()),
        ];
        let vars: HashMap<String, String> = required
            .iter()
            .chain(vars)
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Config::from_lookup(|name| vars.get(name).cloned())
    }

    #[test]
    fn defaults_apply_when_unset() {
        let config = config(&[]).expect("defaults are valid");
        assert_eq!(config.server.port, 8080);
        assert_eq!(config.server.shutdown_timeout, Duration::from_secs(15));
        assert_eq!(config.log_level, "INFO");
        assert_eq!(config.database.url, "postgres://localhost:5432/todo?sslmode=disable");
        assert_eq!(config.database.user, "todo");
        assert_eq!(config.database.password.expose(), "todo");
        assert_eq!(config.database.pool_size, 10);
        assert_eq!(config.openfga.api_url, "http://localhost:8081");
        assert_eq!(config.openfga.store_name, "todo");
        assert_eq!(config.openfga.store_id, None);
        assert!(
            config.cors.allowed_origins.is_empty(),
            "no cross-origin browser access unless configured"
        );
        assert_eq!(config.authentication.session_cookie_name, "example-cookie-id");
        let redis = config.redis.connection_info().expect("connection info");
        assert_eq!(redis.addr(), &redis::ConnectionAddr::Tcp("localhost".to_owned(), 6379));
        assert_eq!(redis.redis_settings().password(), Some("valkey"));
    }

    #[test]
    fn the_redis_password_is_passed_as_it_is() {
        let password = "a/b%41#c?d@e";
        let config = config(&[("REDIS_PASSWORD", password)]).expect("valid");
        let redis = config.redis.connection_info().expect("connection info");
        assert_eq!(redis.redis_settings().password(), Some(password));
    }

    #[test]
    fn an_empty_redis_password_sends_none() {
        let config = config(&[("REDIS_PASSWORD", "")]).expect("valid");
        let redis = config.redis.connection_info().expect("connection info");
        assert_eq!(redis.redis_settings().password(), None);
    }

    #[test]
    fn debug_output_hides_the_password() {
        let config = config(&[("DATABASE_PASSWORD", "hunter2")]).expect("valid");
        let debug = format!("{config:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(debug.contains("password: ***"), "{debug}");
    }

    #[test]
    fn variables_override_defaults() {
        let config = config(&[
            ("SERVER_PORT", "9090"),
            ("SERVER_MANAGEMENT_PORT", "9191"),
            ("SERVER_SHUTDOWN_TIMEOUT", "1m"),
            ("SERVER_MAX_BODY_BYTES", "2048"),
            ("LOG_LEVEL", "debug"),
        ])
        .expect("valid overrides");
        assert_eq!(config.server.port, 9090);
        assert_eq!(config.server.management_port, 9191);
        assert_eq!(config.server.max_body_bytes, 2048);
        assert_eq!(config.server.shutdown_timeout, Duration::from_secs(60));
        assert_eq!(config.log_level, "debug");
    }

    #[test]
    fn max_body_bytes_is_bounded() {
        assert_eq!(config(&[]).expect("defaults").server.max_body_bytes, 1024 * 1024);
        for value in ["0", "67108865", "-1", "1MiB"] {
            let error = config(&[("SERVER_MAX_BODY_BYTES", value)]).expect_err(value);
            assert!(
                error.to_string().starts_with("invalid SERVER_MAX_BODY_BYTES"),
                "{error}"
            );
        }
    }

    #[test]
    fn shutdown_timeout_accepts_common_duration_forms() {
        for (value, seconds) in [("15s", 15), ("2m", 120), ("1m 30s", 90), ("1h", 3600), ("PT45S", 45)] {
            let config = config(&[("SERVER_SHUTDOWN_TIMEOUT", value)]).expect(value);
            assert_eq!(config.server.shutdown_timeout, Duration::from_secs(seconds), "{value}");
        }
        for value in ["-5s", "soon"] {
            let error = config(&[("SERVER_SHUTDOWN_TIMEOUT", value)]).expect_err(value);
            assert!(
                error.to_string().starts_with("invalid SERVER_SHUTDOWN_TIMEOUT"),
                "{error}"
            );
        }
    }

    #[test]
    fn job_settings_default_and_parse() {
        let jobs = config(&[]).expect("defaults").jobs;
        assert_eq!(
            (jobs.workers, jobs.retention, jobs.poll_interval),
            (8, Duration::from_hours(14 * 24), Duration::from_secs(1))
        );
        let jobs = config(&[("JOBS_RETENTION", "72h"), ("JOBS_POLL_INTERVAL", "500ms")])
            .expect("valid")
            .jobs;
        assert_eq!(
            (jobs.retention, jobs.poll_interval),
            (Duration::from_hours(72), Duration::from_millis(500))
        );
        for (name, value) in [
            ("JOBS_WORKERS", "-1"),
            ("JOBS_RETENTION", "0s"),
            ("JOBS_POLL_INTERVAL", "soon"),
        ] {
            let error = config(&[(name, value)]).expect_err(value);
            assert!(error.to_string().starts_with(&format!("invalid {name}")), "{error}");
        }
    }

    #[test]
    fn database_timeouts_default_and_parse() {
        let database = config(&[]).expect("defaults").database;
        assert_eq!(
            (database.acquire_timeout, database.statement_timeout),
            (Duration::from_secs(5), Duration::from_secs(30))
        );
        let database = config(&[
            ("DATABASE_ACQUIRETIMEOUT", "500ms"),
            ("DATABASE_STATEMENTTIMEOUT", "2m"),
        ])
        .expect("valid")
        .database;
        assert_eq!(
            (database.acquire_timeout, database.statement_timeout),
            (Duration::from_millis(500), Duration::from_mins(2))
        );
        for name in ["DATABASE_ACQUIRETIMEOUT", "DATABASE_STATEMENTTIMEOUT"] {
            let error = config(&[(name, "0s")]).expect_err(name);
            assert!(error.to_string().starts_with(&format!("invalid {name}")), "{error}");
        }
    }

    #[test]
    fn idempotency_ttl_defaults_and_parses() {
        assert_eq!(config(&[]).expect("defaults").idempotency.ttl, Duration::from_hours(24));
        assert_eq!(
            config(&[("IDEMPOTENCY_TTL", "90m")]).expect("valid").idempotency.ttl,
            Duration::from_mins(90)
        );
        let error = config(&[("IDEMPOTENCY_TTL", "0s")]).expect_err("zero");
        assert!(error.to_string().starts_with("invalid IDEMPOTENCY_TTL"), "{error}");
    }

    #[test]
    fn allowed_origins_are_split_and_trimmed() {
        let config = config(&[("CORS_ALLOWEDORIGINS", "https://a.example, http://b.example:8443,")]).expect("valid");
        assert_eq!(
            config.cors.allowed_origins,
            ["https://a.example", "http://b.example:8443"]
        );
    }

    #[test]
    fn anything_but_origins_is_refused() {
        for value in [
            "*",
            "http://localhost:5173, https://*.example.com",
            "localhost:5173",
            "https://app.example.com/",
            "https://app.example.com:",
        ] {
            let error = config(&[("CORS_ALLOWEDORIGINS", value)]).expect_err(value);
            assert!(error.to_string().starts_with("invalid CORS_ALLOWEDORIGINS"), "{error}");
        }
    }

    #[test]
    fn oauth_credentials_are_required() {
        for name in ["AUTHENTICATION_OAUTH_CLIENTID", "AUTHENTICATION_OAUTH_CLIENTSECRET"] {
            let error = config(&[(name, "")]).expect_err(name);
            assert!(error.to_string().starts_with(&format!("invalid {name}")), "{error}");
        }
        let error = config(&[("AUTHENTICATION_OAUTH_CLIENTSECRET", "")]).expect_err("unset");
        assert!(
            !error.to_string().contains("\"\""),
            "a secret's value stays out: {error}"
        );
    }

    #[test]
    fn signing_key_is_required_and_at_least_32_bytes() {
        let short = "6819b57a326945c1968f45236589";
        for (key, reason) in [
            ("", "must be set"),
            (
                short,
                "must be at least 32 bytes of hex (64 characters); generate one with openssl rand -hex 32",
            ),
        ] {
            let error = config(&[("AUTHENTICATION_SESSIONSIGNINGKEY", key)]).expect_err(reason);
            assert_eq!(
                error.to_string(),
                format!("invalid AUTHENTICATION_SESSIONSIGNINGKEY: {reason}")
            );
        }
        let key = "ab".repeat(MIN_SIGNING_KEY_BYTES);
        let config = config(&[("AUTHENTICATION_SESSIONSIGNINGKEY", &key)]).expect("a 32-byte key");
        assert_eq!(
            config.authentication.session_signing_key.expose().len(),
            MIN_SIGNING_KEY_BYTES
        );
    }

    #[test]
    fn signing_key_must_be_hex() {
        let error = config(&[("AUTHENTICATION_SESSIONSIGNINGKEY", "not-hex")]).expect_err("not hex");
        assert_eq!(
            error.to_string(),
            "invalid AUTHENTICATION_SESSIONSIGNINGKEY: must be hex"
        );
    }

    #[test]
    fn invalid_value_names_the_variable() {
        let error = config(&[("SERVER_PORT", "70000")]).expect_err("port out of range");
        assert!(
            error.to_string().starts_with("invalid SERVER_PORT=\"70000\""),
            "{error}"
        );
    }
}
