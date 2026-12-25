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
use tracing::Instrument as _;

use super::discord::{DiscordProvider, OAuthError};
use super::session::{Signer, UserSession, random_token};
use super::store::{SessionStore, SessionStoreError};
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

/// Why a session refresh didn't complete: the provider didn't refresh it, or the refreshed session couldn't be stored.
#[derive(Debug)]
enum RefreshError {
    Provider(OAuthError),
    Store(SessionStoreError),
}

impl From<OAuthError> for RefreshError {
    fn from(error: OAuthError) -> Self {
        Self::Provider(error)
    }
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
    /// expiry is refreshed first; `Some((id, session, true))` means it was, and the cookie needs re-issuing. If
    /// Discord can't be reached for the refresh, the session is still valid: it's used as it is, and the next
    /// request tries again. If Discord refuses the refresh, the session is read again: another request may have
    /// refreshed it first (see [`Self::refreshed_elsewhere`]).
    ///
    /// # Errors
    ///
    /// Fails if the session store can't be read or written. That's an outage, not a missing session.
    async fn valid_session(&self, jar: &CookieJar) -> Result<Option<(String, UserSession, bool)>, SessionStoreError> {
        let Some(id) = jar
            .get(&self.inner.cookie_name)
            .and_then(|cookie| self.inner.signer.verify(cookie.value()))
            .map(str::to_owned)
        else {
            return Ok(None);
        };
        let Some(session) = self.inner.store.read(&id).await? else {
            return Ok(None);
        };
        let now = Utc::now();
        if !session.expired_or_expiring_soon(now) {
            return Ok(Some((id, session, false)));
        }
        if session.refresh_token.is_none() {
            // It can't be refreshed, but it's valid until it expires.
            return Ok((session.expiration > now).then_some((id, session, false)));
        }
        // The refresh and the write run in their own task, so a request dropped in between (the client went away)
        // doesn't drop them: Discord may already have replaced the refresh token, and only the stored session has the
        // new one.
        let this = self.clone();
        let (task_id, task_session) = (id.clone(), session.clone());
        let refreshed = tokio::spawn(
            async move {
                let refreshed = this.inner.provider.refresh(&task_session).await?;
                // Stored only if the session still has the refresh token this refresh used, so a logout during it
                // holds.
                let previous = task_session.refresh_token.as_deref().unwrap_or_default();
                let replaced = this
                    .inner
                    .store
                    .replace_refreshed(&task_id, previous, &refreshed)
                    .await
                    .map_err(RefreshError::Store)?;
                Ok::<_, RefreshError>((refreshed, replaced))
            }
            .in_current_span(),
        )
        .await
        .expect("the refresh task doesn't panic");
        match refreshed {
            Ok((refreshed, true)) => Ok(Some((id, refreshed, true))),
            Ok((_, false)) => self.after_changed_during_refresh(id, &session).await,
            Err(RefreshError::Store(error)) => Err(error),
            Err(RefreshError::Provider(error)) => self.after_failed_refresh(id, session, error).await,
        }
    }

    /// Handles a refresh whose session changed before it could be stored: a logout deleted it, so there's no
    /// session, or another request refreshed it first, so that one is used.
    async fn after_changed_during_refresh(
        &self,
        id: String,
        session: &UserSession,
    ) -> Result<Option<(String, UserSession, bool)>, SessionStoreError> {
        let Some(stored) = self.inner.store.read(&id).await? else {
            tracing::info!(user_id = session.user_id, "session ended during its refresh");
            return Ok(None);
        };
        Ok(Some((id, stored, true)))
    }

    /// Handles a refresh the provider didn't complete: keeps the session if Discord is unavailable, and otherwise
    /// uses a refresh another request stored, or signs the user out.
    async fn after_failed_refresh(
        &self,
        id: String,
        session: UserSession,
        error: OAuthError,
    ) -> Result<Option<(String, UserSession, bool)>, SessionStoreError> {
        if error.is_unavailable() {
            tracing::warn!(
                user_id = session.user_id,
                error = %ErrorChain(&error),
                "token refresh failed, Discord unavailable: keeping the session"
            );
            return Ok(Some((id, session, false)));
        }
        if let Some(stored) = self.refreshed_elsewhere(&id, &session).await? {
            return Ok(Some((id, stored, true)));
        }
        tracing::warn!(
            user_id = session.user_id,
            error = %ErrorChain(&error),
            "token refresh failed, re-authentication required"
        );
        Ok(None)
    }

    /// The session stored under `id`, if another request refreshed it since `session` was read: its refresh token
    /// differs from the one Discord just refused.
    ///
    /// The requests a page sends at once all refresh a session close to expiry. A provider that accepts a refresh
    /// token only once refuses all but the first; without this check, those requests would sign the user out. A
    /// refusal that arrives after the first request's refresh but before it stored the session is still a 401.
    ///
    /// # Errors
    ///
    /// Fails if the session store can't be read.
    async fn refreshed_elsewhere(
        &self,
        id: &str,
        session: &UserSession,
    ) -> Result<Option<UserSession>, SessionStoreError> {
        Ok(self
            .inner
            .store
            .read(id)
            .await?
            .filter(|stored| stored.refresh_token != session.refresh_token))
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
/// its `fetch` into the provider's login page). A session close to expiry is refreshed first. If Discord refuses
/// the refresh, the user has to sign in again, unless another request already refreshed the session; if it can't be
/// reached, the session is used as it is. A session store that fails is a 500, so an outage isn't mistaken for being
/// signed out.
pub async fn require_session(
    State(authenticator): State<Authenticator>,
    jar: CookieJar,
    request: Request,
    next: Next,
) -> Response {
    let (id, session, refreshed) = match authenticator.valid_session(&jar).await {
        Ok(Some(valid)) => valid,
        Ok(None) => return Problem::authentication_required().into_response(),
        Err(error) => return Problem::unexpected(&error).into_response(),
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
///
/// If the session can't be deleted, it's a 500: the session may still be valid, so the user isn't signed out, and the
/// client can try again. The cookie is cleared either way.
async fn logout(State(authenticator): State<Authenticator>, jar: CookieJar) -> Response {
    let id = jar
        .get(&authenticator.inner.cookie_name)
        .and_then(|cookie| authenticator.inner.signer.verify(cookie.value()).map(str::to_owned));
    let jar = jar.add(authenticator.removal(&authenticator.inner.cookie_name));
    if let Some(id) = id
        && let Err(error) = authenticator.inner.store.invalidate(&id).await
    {
        return (jar, Problem::unexpected(&error)).into_response();
    }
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
