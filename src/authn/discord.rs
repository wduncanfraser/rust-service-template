//! The Discord OAuth 2.0 authorization-code flow and token refresh.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use reqwest::StatusCode;
use serde::Deserialize;
use tracing::Instrument as _;

use super::session::UserSession;
use crate::config;

/// Discord's OAuth endpoints. Tests point them at a stand-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscordEndpoints {
    pub authorize: String,
    pub token: String,
    pub identity: String,
}

impl Default for DiscordEndpoints {
    fn default() -> Self {
        Self {
            authorize: "https://discord.com/oauth2/authorize".to_owned(),
            token: "https://discord.com/api/oauth2/token".to_owned(),
            identity: "https://discord.com/api/oauth2/@me".to_owned(),
        }
    }
}

/// The code exchange, identity lookup or token refresh failed.
#[derive(Debug, thiserror::Error)]
#[error("OAuth {step} failed")]
pub struct OAuthError {
    step: &'static str,
    unavailable: bool,
    #[source]
    source: Box<dyn std::error::Error + Send + Sync>,
}

impl OAuthError {
    /// The provider rejected the request.
    fn rejected(step: &'static str, source: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        Self {
            step,
            unavailable: false,
            source: source.into(),
        }
    }

    /// A failed call to the token endpoint: a 400 or 401 answer is a rejection, as OAuth answers a bad grant or
    /// client; no answer, any other status (a 429 included) or an unreadable body means the provider is unavailable.
    fn token(step: &'static str, error: reqwest::Error) -> Self {
        let rejected = error
            .status()
            .is_some_and(|status| status == StatusCode::BAD_REQUEST || status == StatusCode::UNAUTHORIZED);
        Self {
            step,
            unavailable: !rejected,
            source: error.into(),
        }
    }

    /// A failed identity lookup: only 401 and 403 reject the token; anything else means the provider is
    /// unavailable.
    fn identity(error: reqwest::Error) -> Self {
        let rejected = error
            .status()
            .is_some_and(|status| status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN);
        Self {
            step: "identity lookup",
            unavailable: !rejected,
            source: error.into(),
        }
    }

    /// Whether the provider couldn't be reached, or answered with a server error or an unreadable response,
    /// rather than rejecting the request.
    #[must_use]
    pub const fn is_unavailable(&self) -> bool {
        self.unavailable
    }
}

/// Signs users in with Discord.
#[derive(Debug, Clone)]
pub struct DiscordProvider {
    client: reqwest::Client,
    endpoints: DiscordEndpoints,
    client_id: String,
    client_secret: config::Secret,
    callback_url: String,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: i64,
}

#[derive(Deserialize)]
struct Identity {
    expires: DateTime<Utc>,
    user: IdentityUser,
}

#[derive(Deserialize)]
struct IdentityUser {
    id: String,
}

impl DiscordProvider {
    /// # Errors
    ///
    /// Fails if the HTTP client can't be built (no TLS backend).
    pub fn new(config: &config::OAuth, endpoints: DiscordEndpoints) -> Result<Self, reqwest::Error> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .build()?;
        Ok(Self {
            client,
            endpoints,
            client_id: config.client_id.clone(),
            client_secret: config.client_secret.clone(),
            callback_url: config.callback_url.clone(),
        })
    }

    /// Where `/login` sends the browser. `state` must be checked on the callback.
    #[must_use]
    pub fn authorize_url(&self, state: &str) -> String {
        let query = [
            ("response_type", "code"),
            ("client_id", self.client_id.as_str()),
            ("redirect_uri", self.callback_url.as_str()),
            ("scope", "identify"),
            ("state", state),
        ];
        let query: String = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(query)
            .finish();
        format!("{}?{query}", self.endpoints.authorize)
    }

    /// Trades an authorization code for tokens, looks up the user and builds their session.
    ///
    /// # Errors
    ///
    /// Fails if Discord rejects the code or the identity lookup fails; [`OAuthError::is_unavailable`] tells an
    /// outage from a rejection.
    pub async fn exchange(&self, code: &str) -> Result<UserSession, OAuthError> {
        let token = self
            .token(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", &self.callback_url),
            ])
            .await
            .map_err(|e| OAuthError::token("code exchange", e))?;
        let identity: Identity = self
            .send(
                self.client
                    .get(&self.endpoints.identity)
                    .bearer_auth(&token.access_token),
            )
            .await
            .map_err(OAuthError::identity)?;
        if identity.user.id.is_empty() {
            return Err(OAuthError {
                step: "identity lookup",
                unavailable: true,
                source: "the identity has no user id".into(),
            });
        }
        Ok(UserSession {
            user_id: identity.user.id,
            access_token: token.access_token,
            refresh_token: token.refresh_token,
            expiration: identity.expires,
        })
    }

    /// Exchanges the session's refresh token for new tokens.
    ///
    /// # Errors
    ///
    /// Fails if the session has no refresh token or Discord rejects it.
    pub async fn refresh(&self, session: &UserSession) -> Result<UserSession, OAuthError> {
        let refresh_token = session
            .refresh_token
            .as_deref()
            .ok_or_else(|| OAuthError::rejected("token refresh", "the session has no refresh token"))?;
        let token = self
            .token(&[("grant_type", "refresh_token"), ("refresh_token", refresh_token)])
            .await
            .map_err(|e| OAuthError::token("token refresh", e))?;
        Ok(UserSession {
            user_id: session.user_id.clone(),
            access_token: token.access_token,
            refresh_token: token.refresh_token.or_else(|| session.refresh_token.clone()),
            expiration: Utc::now() + TimeDelta::seconds(token.expires_in),
        })
    }

    /// Calls the token endpoint, with the client credentials in the form body.
    async fn token(&self, grant: &[(&str, &str)]) -> Result<TokenResponse, reqwest::Error> {
        let mut form = vec![
            ("client_id", self.client_id.as_str()),
            ("client_secret", self.client_secret.expose()),
        ];
        form.extend_from_slice(grant);
        self.send(self.client.post(&self.endpoints.token).form(&form)).await
    }

    /// Sends `request` in a client span and decodes a successful JSON response. The span doesn't propagate the
    /// trace to the provider: a third party has no use for it.
    async fn send<T: serde::de::DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<T, reqwest::Error> {
        let request = request.build()?;
        let span = tracing::info_span!(
            "HTTP client request",
            otel.name = %request.method(),
            otel.kind = "client",
            otel.status_code = tracing::field::Empty,
            http.request.method = %request.method(),
            server.address = request.url().host_str().unwrap_or_default(),
            url.path = request.url().path(),
            http.response.status_code = tracing::field::Empty,
        );
        async {
            let result = async {
                let response = self.client.execute(request).await?;
                tracing::Span::current().record("http.response.status_code", response.status().as_u16());
                response.error_for_status()?.json().await
            }
            .await;
            if result.is_err() {
                tracing::Span::current().record("otel.status_code", "ERROR");
            }
            result
        }
        .instrument(span)
        .await
    }
}
