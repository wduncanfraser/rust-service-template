//! Drives the whole router in process, and stands in for Discord's OAuth endpoints.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{Form, State};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::routing::{get, post};
use chrono::{TimeDelta, Utc};
use http_body_util::BodyExt;
use rust_service_template::authn::{DiscordEndpoints, SessionStore, Signer, UserSession};
use serde_json::{Value, json};
use tokio::sync::Barrier;
use tower::ServiceExt;
use uuid::Uuid;

/// The session cookie's name in tests.
pub const COOKIE_NAME: &str = "test-session";
/// The cookie signing key in tests, in hex.
pub const SIGNING_KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

/// The stand-in accepts this authorization code.
pub const GOOD_CODE: &str = "good-code";
/// The stand-in's token endpoint fails with a 503 for this authorization code.
pub const TOKEN_OUTAGE_CODE: &str = "token-outage";
/// The stand-in exchanges this authorization code for a token its identity endpoint fails with a 503 on.
pub const IDENTITY_OUTAGE_CODE: &str = "identity-outage";
/// The stand-in accepts this refresh token.
pub const GOOD_REFRESH_TOKEN: &str = "good-refresh";
/// The stand-in's token endpoint fails with a 503 for this refresh token.
pub const REFRESH_OUTAGE_TOKEN: &str = "refresh-outage";
/// The stand-in's token endpoint rate-limits this authorization code with a 429.
pub const TOKEN_RATE_LIMITED_CODE: &str = "token-rate-limited";
/// The stand-in's token endpoint rate-limits this refresh token with a 429.
pub const REFRESH_RATE_LIMITED_TOKEN: &str = "refresh-rate-limited";
/// The user the stand-in signs in.
pub const DISCORD_USER: &str = "discord-user";

/// A response, with its body parsed as JSON (`Null` if empty or not JSON).
#[derive(Debug)]
pub struct TestResponse {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Value,
    /// The body as sent.
    pub raw: Vec<u8>,
}

impl TestResponse {
    pub fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", |v| v.to_str().expect("ASCII header"))
    }

    /// The `Set-Cookie` header for `name`.
    pub fn set_cookie(&self, name: &str) -> Option<&str> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|v| v.starts_with(&format!("{name}=")))
    }

    /// Asserts a Problem Details response with this status and type suffix (`not-found`, ...).
    pub fn assert_problem(&self, status: u16, kind: &str) {
        assert_eq!(self.status.as_u16(), status, "{self:?}");
        assert_eq!(self.header("content-type"), "application/problem+json", "{self:?}");
        assert_eq!(
            self.body["type"],
            format!("https://example.com/errors/{kind}"),
            "{self:?}"
        );
        assert_eq!(self.body["status"], status, "{self:?}");
        assert!(
            self.body["instance"]
                .as_str()
                .is_some_and(|i| i.starts_with("urn:request:")),
            "{self:?}"
        );
    }
}

/// Sends requests to the router, with a cookie header if set.
#[derive(Clone)]
pub struct Client {
    pub app: Router,
    pub cookie: Option<String>,
}

impl Client {
    pub async fn send(&self, method: Method, path: &str, body: Option<Value>) -> TestResponse {
        self.send_with(method, path, &[], body).await
    }

    /// [`Self::send`] with extra request headers.
    pub async fn send_with(
        &self,
        method: Method,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> TestResponse {
        let request = headers
            .iter()
            .fold(Request::builder().method(method).uri(path), |request, (name, value)| {
                request.header(*name, *value)
            });
        let request = match body {
            Some(body) => request
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string())),
            None => request.body(Body::empty()),
        }
        .expect("valid request");
        self.request(request).await
    }

    /// Sends `request`, adding the cookie header if set.
    pub async fn request(&self, mut request: Request<Body>) -> TestResponse {
        if let Some(cookie) = &self.cookie {
            request
                .headers_mut()
                .insert(header::COOKIE, cookie.parse().expect("cookie header"));
        }
        let response = self
            .app
            .clone()
            .oneshot(request)
            .await
            .expect("the router is infallible");
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.expect("body").to_bytes();
        TestResponse {
            status,
            headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            raw: bytes.to_vec(),
        }
    }

    pub async fn get(&self, path: &str) -> TestResponse {
        self.send(Method::GET, path, None).await
    }

    pub async fn post(&self, path: &str, body: Value) -> TestResponse {
        self.send(Method::POST, path, Some(body)).await
    }

    pub async fn put(&self, path: &str, body: Value) -> TestResponse {
        self.send(Method::PUT, path, Some(body)).await
    }

    pub async fn delete(&self, path: &str) -> TestResponse {
        self.send(Method::DELETE, path, None).await
    }

    /// The same client with another cookie header.
    #[must_use]
    pub fn with_cookie(&self, cookie: impl Into<String>) -> Self {
        Self {
            app: self.app.clone(),
            cookie: Some(cookie.into()),
        }
    }
}

/// Stores a session for `user` and returns the cookie header that names it, as `/callback` would.
pub async fn session_cookie(
    store: &SessionStore,
    user: &str,
    expires_in: TimeDelta,
    refresh_token: Option<&str>,
) -> String {
    let id = Uuid::new_v4().simple().to_string();
    let session = UserSession {
        user_id: user.to_owned(),
        access_token: "test-access".to_owned(),
        refresh_token: refresh_token.map(str::to_owned),
        expiration: Utc::now() + expires_in,
    };
    store.write(&id, &session).await.expect("store session");
    signed_cookie(&id)
}

/// A validly signed session cookie naming `id`, whether or not a session is stored under it.
pub fn signed_cookie(id: &str) -> String {
    let signer = Signer::new(&hex::decode(SIGNING_KEY).expect("hex key"));
    format!("{COOKIE_NAME}={}", signer.sign(id))
}

/// Refresh tokens the Discord stand-in holds, then refuses or grants. Refused, it's a provider refusing a refresh token
/// another request has just used: while it holds one, a test can change the stored session, as that other request
/// would. Granted, a test can drop the request while Discord is answering.
#[derive(Clone, Default)]
pub struct HeldRefreshes(Arc<Mutex<HashMap<String, HeldRefresh>>>);

/// A held refresh's barrier, and whether the stand-in grants it.
type HeldRefresh = (Arc<Barrier>, bool);

impl HeldRefreshes {
    /// Holds the next refresh with `token`. Wait on the returned barrier once for the refresh to arrive, and again to
    /// let the stand-in refuse it.
    pub fn hold(&self, token: &str) -> Arc<Barrier> {
        self.insert(token, false)
    }

    /// Like [`Self::hold`], but the stand-in then grants the refresh, with the refresh token `discord-refresh`.
    pub fn hold_then_grant(&self, token: &str) -> Arc<Barrier> {
        self.insert(token, true)
    }

    fn insert(&self, token: &str, grant: bool) -> Arc<Barrier> {
        let barrier = Arc::new(Barrier::new(2));
        self.0
            .lock()
            .expect("held refreshes")
            .insert(token.to_owned(), (Arc::clone(&barrier), grant));
        barrier
    }

    fn take(&self, token: &str) -> Option<HeldRefresh> {
        self.0.lock().expect("held refreshes").remove(token)
    }
}

/// Serves stand-ins for Discord's token and identity endpoints on a local port, for the life of the runtime.
pub async fn start_discord() -> (DiscordEndpoints, HeldRefreshes) {
    async fn token(
        State(held): State<HeldRefreshes>,
        Form(form): Form<Vec<(String, String)>>,
    ) -> (StatusCode, axum::Json<Value>) {
        let field = |name: &str| form.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
        let mut granted = false;
        if field("grant_type") == Some("refresh_token")
            && let Some((barrier, grant)) = field("refresh_token").and_then(|token| held.take(token))
        {
            barrier.wait().await;
            barrier.wait().await;
            if !grant {
                return (StatusCode::BAD_REQUEST, axum::Json(json!({"error": "invalid_grant"})));
            }
            granted = true;
        }
        let client_ok = field("client_id") == Some("test-client") && field("client_secret") == Some("test-secret");
        let access_token = match (field("grant_type"), field("code"), field("refresh_token")) {
            (Some("authorization_code"), Some(TOKEN_OUTAGE_CODE), _)
            | (Some("refresh_token"), _, Some(REFRESH_OUTAGE_TOKEN)) => {
                return (StatusCode::SERVICE_UNAVAILABLE, axum::Json(Value::Null));
            }
            (Some("authorization_code"), Some(TOKEN_RATE_LIMITED_CODE), _)
            | (Some("refresh_token"), _, Some(REFRESH_RATE_LIMITED_TOKEN)) => {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    axum::Json(json!({"message": "You are being rate limited."})),
                );
            }
            (Some("authorization_code"), Some(GOOD_CODE), _) | (Some("refresh_token"), _, Some(GOOD_REFRESH_TOKEN))
                if client_ok =>
            {
                "discord-access"
            }
            (Some("authorization_code"), Some(IDENTITY_OUTAGE_CODE), _) if client_ok => "identity-outage-access",
            (Some("refresh_token"), _, _) if granted && client_ok => "discord-access",
            _ => return (StatusCode::BAD_REQUEST, axum::Json(json!({"error": "invalid_grant"}))),
        };
        let response = json!({"access_token": access_token, "refresh_token": "discord-refresh", "expires_in": 604_800});
        (StatusCode::OK, axum::Json(response))
    }

    async fn identity(headers: HeaderMap) -> (StatusCode, axum::Json<Value>) {
        match headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
            Some("Bearer discord-access") => {}
            Some("Bearer identity-outage-access") => return (StatusCode::SERVICE_UNAVAILABLE, axum::Json(Value::Null)),
            _ => return (StatusCode::UNAUTHORIZED, axum::Json(Value::Null)),
        }
        let expires = (Utc::now() + TimeDelta::days(7)).to_rfc3339();
        let response =
            json!({"scopes": ["identify"], "expires": expires, "user": {"id": DISCORD_USER, "username": "test"}});
        (StatusCode::OK, axum::Json(response))
    }

    let held = HeldRefreshes::default();
    let app = Router::new()
        .route("/api/oauth2/token", post(token))
        .route("/api/oauth2/@me", get(identity))
        .with_state(held.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the Discord stand-in");
    let address = listener.local_addr().expect("local address");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve the Discord stand-in") });
    let endpoints = DiscordEndpoints {
        authorize: "https://discord.example/oauth2/authorize".to_owned(),
        token: format!("http://{address}/api/oauth2/token"),
        identity: format!("http://{address}/api/oauth2/@me"),
    };
    (endpoints, held)
}
