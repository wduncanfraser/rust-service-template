//! Configuration from environment variables. Unset variables take the documented defaults.

use std::time::Duration;

/// Service configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub server: Server,
    /// `LOG_LEVEL`: minimum log level (`trace`, `debug`, `info`, `warn` or `error`). Default `INFO`.
    pub log_level: String,
}

/// HTTP server settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    /// `SERVER_PORT`. Default `8080`.
    pub port: u16,
    /// `SERVER_SHUTDOWN_TIMEOUT`: how long in-flight requests may run after a shutdown signal, as a
    /// duration such as `15s`. Default `15s`.
    pub shutdown_timeout: Duration,
}

/// A variable is set to a value that can't be parsed.
#[derive(Debug, thiserror::Error)]
#[error("invalid {name}={value:?}: {reason}")]
pub struct ConfigError {
    name: &'static str,
    value: String,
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
                shutdown_timeout: var(&lookup, "SERVER_SHUTDOWN_TIMEOUT", "15s", |v| {
                    humantime::parse_duration(v).map_err(|e| e.to_string())
                })?,
            },
            log_level: lookup("LOG_LEVEL").unwrap_or_else(|| "INFO".to_owned()),
        })
    }
}

/// Parses the variable `name`, or `default` when it is unset.
fn var<T>(
    lookup: &impl Fn(&str) -> Option<String>,
    name: &'static str,
    default: &str,
    parse: impl FnOnce(&str) -> Result<T, String>,
) -> Result<T, ConfigError> {
    let value = lookup(name).unwrap_or_else(|| default.to_owned());
    parse(&value).map_err(|reason| ConfigError { name, value, reason })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn config(vars: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let vars: HashMap<String, String> = vars.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        Config::from_lookup(|name| vars.get(name).cloned())
    }

    #[test]
    fn defaults_apply_when_unset() {
        let config = config(&[]).expect("defaults are valid");
        assert_eq!(config.server.port, 8080);
        assert_eq!(config.server.shutdown_timeout, Duration::from_secs(15));
        assert_eq!(config.log_level, "INFO");
    }

    #[test]
    fn variables_override_defaults() {
        let config = config(&[
            ("SERVER_PORT", "9090"),
            ("SERVER_SHUTDOWN_TIMEOUT", "1m"),
            ("LOG_LEVEL", "debug"),
        ])
        .expect("valid overrides");
        assert_eq!(config.server.port, 9090);
        assert_eq!(config.server.shutdown_timeout, Duration::from_secs(60));
        assert_eq!(config.log_level, "debug");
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
