//! `GET /login`, `/callback` and `/sessions`, `POST /logout`, and the middleware that requires a session.

use std::sync::Arc;

use axum::extract::{Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::discord::DiscordProvider;
use super::session::{Signer, UserSession, random_token};
use super::store::SessionStore;
use crate::config;
use crate::core::error::ErrorChain;
use crate::http::problem::Problem;

const STATE_COOKIE: &str = "oauth_state";
/// How long a login may take, from `/login` to `/callback`.
const STATE_TTL_SECONDS: i64 = 600;

tokio::task_local! {
    static CURRENT_USER: String;
}

/// The signed-in user's id, inside [`require_session`].
#[must_use]
pub fn current_user() -> Option<String> {
    CURRENT_USER.try_with(Clone::clone).ok()
}

/// Owns the session cookie: serves the sign-in routes and checks sessions on protected ones.
#[derive(Debug, Clone)]
pub struct Authenticator {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    cookie_name: String,
    post_login_url: String,
    secure_cookies: bool,
    signer: Signer,
    store: SessionStore,
    provider: DiscordProvider,
}

impl Authenticator {
    /// Cookies are marked `Secure` when the OAuth callback is served over `https`.
    #[must_use]
    pub fn new(config: &config::Authentication, store: SessionStore, provider: DiscordProvider) -> Self {
        Self {
            inner: Arc::new(Inner {
                cookie_name: config.session_cookie_name.clone(),
                post_login_url: config.oauth.post_login_redirect_url.clone(),
                secure_cookies: config.oauth.callback_url.starts_with("https://"),
                signer: Signer::new(config.session_signing_key.expose()),
                store,
                provider,
            }),
        }
    }

    /// `GET /login`, `/callback` and `/sessions` (which requires a session), and `POST /logout`.
    pub fn routes(&self) -> Router {
        let sessions = Router::new()
            .route("/sessions", get(sessions))
            .layer(from_fn_with_state(self.clone(), require_session));
        Router::new()
            .route("/login", get(login))
            .route("/callback", get(callback))
            .route("/logout", post(logout))
            .merge(sessions)
            .with_state(self.clone())
    }

    /// The session the request's cookie names, if it is signed, stored and not expired. A session close to
    /// expiry is refreshed first; `Some((session, true))` means it was, and the cookie needs re-issuing.
    async fn valid_session(&self, jar: &CookieJar) -> Option<(String, UserSession, bool)> {
        let cookie = jar.get(&self.inner.cookie_name)?;
        let id = self.inner.signer.verify(cookie.value())?.to_owned();
        let session = match self.inner.store.read(&id).await {
            Ok(session) => session?,
            Err(error) => {
                tracing::error!(error = %error, "read session failed");
                return None;
            }
        };
        if !session.expired_or_expiring_soon(Utc::now()) {
            return Some((id, session, false));
        }
        session.refresh_token.as_ref()?;
        let refreshed = match self.inner.provider.refresh(&session).await {
            Ok(refreshed) => refreshed,
            Err(error) => {
                tracing::warn!(user_id = session.user_id, error = %error, "token refresh failed, re-authentication required");
                return None;
            }
        };
        if let Err(error) = self.inner.store.write(&id, &refreshed).await {
            tracing::error!(error = %error, "store refreshed session failed");
            return None;
        }
        Some((id, refreshed, true))
    }

    fn session_cookie(&self, id: &str, session: &UserSession) -> Cookie<'static> {
        let max_age = (session.expiration - Utc::now()).num_seconds().max(0);
        self.cookie(self.inner.cookie_name.clone(), self.inner.signer.sign(id), max_age)
    }

    fn cookie(&self, name: String, value: String, max_age_seconds: i64) -> Cookie<'static> {
        Cookie::build((name, value))
            .path("/")
            .max_age(cookie::time::Duration::seconds(max_age_seconds))
            .http_only(true)
            .secure(self.inner.secure_cookies)
            .same_site(SameSite::Lax)
            .build()
    }

    /// An expired cookie, which makes the browser delete it.
    fn removal(&self, name: &str) -> Cookie<'static> {
        self.cookie(name.to_owned(), String::new(), 0)
    }
}

/// Lets a request through only with a valid session, making its user available to handlers
/// ([`current_user`]); anything else gets a 401 Problem Details, which a frontend can act on (a redirect would send
/// its `fetch` into the provider's login page). A session close to expiry is refreshed first, and if that fails
/// the user has to sign in again.
pub async fn require_session(
    State(authenticator): State<Authenticator>,
    jar: CookieJar,
    request: Request,
    next: Next,
) -> Response {
    let Some((id, session, refreshed)) = authenticator.valid_session(&jar).await else {
        return Problem::authentication_required().into_response();
    };
    let response = CURRENT_USER.scope(session.user_id.clone(), next.run(request)).await;
    if refreshed {
        // The cookie's lifetime follows the session's, so re-issue it with the new expiry.
        return (jar.add(authenticator.session_cookie(&id, &session)), response).into_response();
    }
    response
}

/// Starts the OAuth flow. The state is bound to this browser by a short-lived cookie and checked on the
/// callback, which stops login CSRF. `SameSite=Lax` (not `Strict`), so the cookie comes back on the
/// provider's top-level redirect.
async fn login(State(authenticator): State<Authenticator>, jar: CookieJar) -> Response {
    let state = random_token();
    let url = authenticator.inner.provider.authorize_url(&state);
    let jar = jar.add(authenticator.cookie(STATE_COOKIE.to_owned(), state, STATE_TTL_SECONDS));
    (jar, redirect(&url)).into_response()
}

#[derive(Deserialize)]
struct CallbackQuery {
    state: Option<String>,
    code: Option<String>,
}

async fn callback(
    State(authenticator): State<Authenticator>,
    jar: CookieJar,
    Query(query): Query<CallbackQuery>,
) -> Response {
    let expected = jar.get(STATE_COOKIE).map(|cookie| cookie.value().to_owned());
    // The state is single use: clear it whatever happens next.
    let jar = jar.add(authenticator.removal(STATE_COOKIE));
    let state_matches = query
        .state
        .as_deref()
        .is_some_and(|state| !state.is_empty() && Some(state) == expected.as_deref());
    if !state_matches {
        return (jar, oauth_failed("OAuth state missing or mismatched")).into_response();
    }
    let Some(code) = query.code.filter(|code| !code.is_empty()) else {
        return (jar, oauth_failed("OAuth callback has no code")).into_response();
    };
    let session = match authenticator.inner.provider.exchange(&code).await {
        Ok(session) => session,
        Err(error) if error.is_unavailable() => {
            tracing::error!(error = %ErrorChain(&error), "OAuth provider unavailable");
            return (jar, Problem::provider_unavailable()).into_response();
        }
        Err(error) => return (jar, oauth_failed(ErrorChain(&error))).into_response(),
    };
    let id = random_token();
    if let Err(error) = authenticator.inner.store.write(&id, &session).await {
        return (jar, Problem::unexpected(&error)).into_response();
    }
    let jar = jar.add(authenticator.session_cookie(&id, &session));
    (jar, redirect(&authenticator.inner.post_login_url)).into_response()
}

/// Ends the session, if there is one, and clears its cookie. It's a POST so another site can't sign the user out:
/// `SameSite=Lax` sends the cookie on a cross-site GET navigation, not on a POST. A frontend calls it with `fetch` and
/// routes the user itself.
async fn logout(State(authenticator): State<Authenticator>, jar: CookieJar) -> Response {
    let id = jar
        .get(&authenticator.inner.cookie_name)
        .and_then(|cookie| authenticator.inner.signer.verify(cookie.value()).map(str::to_owned));
    if let Some(id) = id
        && let Err(error) = authenticator.inner.store.invalidate(&id).await
    {
        tracing::error!(error = %error, "invalidate session failed");
    }
    let jar = jar.add(authenticator.removal(&authenticator.inner.cookie_name));
    (jar, StatusCode::NO_CONTENT).into_response()
}

/// What `/sessions` returns for each of the user's sessions: never the tokens.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionSummary {
    user_id: String,
    expiration: DateTime<Utc>,
}

async fn sessions(State(authenticator): State<Authenticator>) -> Response {
    let Some(user_id) = current_user() else {
        return Problem::authentication_required().into_response();
    };
    match authenticator.inner.store.list_by_user(&user_id).await {
        Ok(sessions) => Json(
            sessions
                .into_iter()
                .map(|s| SessionSummary {
                    user_id: s.user_id,
                    expiration: s.expiration,
                })
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(error) => Problem::unexpected(&error).into_response(),
    }
}

fn oauth_failed(cause: impl std::fmt::Display) -> Problem {
    tracing::warn!(error = %cause, "OAuth processing failed");
    Problem::unauthorized()
}

/// A `302 Found` to `location`.
fn redirect(location: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, location.to_owned())]).into_response()
}
