//! `/login`, `/callback`, `/logout`, `/sessions` and session refresh, against a stand-in for Discord.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use redis::AsyncCommands;
use rust_service_template::authn::UserSession;
use serde_json::Value;
use uuid::Uuid;

use axum::http::Method;

use crate::http_support::{
    COOKIE_NAME, DISCORD_USER, GOOD_CODE, GOOD_REFRESH_TOKEN, IDENTITY_OUTAGE_CODE, REFRESH_OUTAGE_TOKEN,
    REFRESH_RATE_LIMITED_TOKEN, TOKEN_OUTAGE_CODE, TOKEN_RATE_LIMITED_CODE, session_cookie, signed_cookie,
};
use crate::support::{Test, TestContext, tests, user};

pub fn tests() -> Vec<Test> {
    tests!(
        login_binds_a_state_to_the_browser,
        callback_rejects_a_missing_or_mismatched_state,
        callback_rejects_a_code_the_provider_refuses,
        callback_rejects_a_denied_consent,
        callback_is_502_when_the_provider_fails,
        callback_signs_in,
        unauthenticated_api_calls_get_401,
        sessions_lists_the_users_sessions_without_tokens,
        logout_ends_the_session,
        logout_without_a_session_succeeds,
        get_logout_does_not_end_the_session,
        sessions_near_expiry_are_refreshed,
        failed_refresh_requires_signing_in_again,
        session_without_a_refresh_token_is_used_until_it_expires,
        refresh_that_cannot_reach_discord_keeps_the_session,
        rate_limited_refresh_keeps_the_session,
        refresh_finishes_when_the_request_is_dropped,
        refresh_refused_after_another_request_refreshed_keeps_the_session,
        logout_during_a_refresh_holds,
        refresh_finishing_after_another_uses_that_session,
        session_index_expires_with_the_last_session,
    )
}

/// The `name=value` pair of a `Set-Cookie` header.
fn pair(set_cookie: &str) -> &str {
    set_cookie.split(';').next().unwrap_or_default()
}

async fn login_binds_a_state_to_the_browser(cx: TestContext) {
    let response = cx.anonymous().get("/login").await;
    assert_eq!(response.status, 302, "{response:?}");
    let location = response.header("location");
    assert!(
        location.starts_with("https://discord.example/oauth2/authorize?"),
        "{location}"
    );
    assert!(
        location.contains("client_id=test-client") && location.contains("scope=identify"),
        "{location}"
    );

    let cookie = response.set_cookie("oauth_state").expect("state cookie");
    let state = pair(cookie).trim_start_matches("oauth_state=");
    assert_eq!(state.len(), 64, "{cookie}");
    assert!(location.contains(&format!("state={state}")), "{location}");
    for attribute in ["HttpOnly", "SameSite=Lax", "Path=/", "Max-Age=600"] {
        assert!(cookie.contains(attribute), "{cookie} lacks {attribute}");
    }
}

async fn callback_rejects_a_missing_or_mismatched_state(cx: TestContext) {
    let client = cx.anonymous();
    let no_cookie = client.get(&format!("/callback?state=abc&code={GOOD_CODE}")).await;
    no_cookie.assert_problem(401, "unauthorized");
    assert_eq!(no_cookie.body["detail"], "Authentication failed, please try again");

    let mismatched = client
        .with_cookie("oauth_state=expected")
        .get(&format!("/callback?state=other&code={GOOD_CODE}"))
        .await;
    mismatched.assert_problem(401, "unauthorized");
    let cleared = mismatched
        .set_cookie("oauth_state")
        .expect("the state cookie is cleared");
    assert!(cleared.contains("Max-Age=0"), "{cleared}");
}

async fn callback_rejects_a_code_the_provider_refuses(cx: TestContext) {
    let response = cx
        .anonymous()
        .with_cookie("oauth_state=s")
        .get("/callback?state=s&code=bad")
        .await;
    response.assert_problem(401, "unauthorized");
    assert!(response.set_cookie(COOKIE_NAME).is_none());
}

async fn callback_rejects_a_denied_consent(cx: TestContext) {
    let response = cx
        .anonymous()
        .with_cookie("oauth_state=s")
        .get("/callback?state=s&error=access_denied")
        .await;
    response.assert_problem(401, "unauthorized");
    let cleared = response.set_cookie("oauth_state").expect("the state cookie is cleared");
    assert!(cleared.contains("Max-Age=0"), "{cleared}");
}

async fn callback_is_502_when_the_provider_fails(cx: TestContext) {
    // A 429 is Discord being unavailable, not refusing the code.
    for code in [TOKEN_OUTAGE_CODE, TOKEN_RATE_LIMITED_CODE, IDENTITY_OUTAGE_CODE] {
        let response = cx
            .anonymous()
            .with_cookie("oauth_state=s")
            .get(&format!("/callback?state=s&code={code}"))
            .await;
        response.assert_problem(502, "bad-gateway");
        assert_eq!(
            response.body["detail"], "Sign-in provider unavailable, please try again later",
            "{code}"
        );
        assert!(response.set_cookie(COOKIE_NAME).is_none(), "{code}");
    }
}

async fn unauthenticated_api_calls_get_401(cx: TestContext) {
    let client = cx.anonymous();
    for (method, path) in [
        (Method::GET, "/api/v1/todo-lists"),
        (Method::PATCH, "/api/v1/todo-lists"),
        (Method::GET, "/api/v1/no-such-path"),
        (Method::GET, "/sessions"),
    ] {
        let response = client.send(method.clone(), path, None).await;
        response.assert_problem(401, "unauthorized");
        assert_eq!(response.body["detail"], "Authentication required", "{method} {path}");
    }
}

async fn callback_signs_in(cx: TestContext) {
    let response = cx
        .anonymous()
        .with_cookie("oauth_state=s")
        .get(&format!("/callback?state=s&code={GOOD_CODE}"))
        .await;
    assert_eq!(response.status, 302, "{response:?}");
    assert_eq!(response.header("location"), "http://localhost:5173/");
    let session = response.set_cookie(COOKIE_NAME).expect("session cookie");
    assert!(
        session.contains("HttpOnly") && session.contains("Max-Age="),
        "{session}"
    );

    let lists = cx
        .anonymous()
        .with_cookie(pair(session))
        .get("/api/v1/todo-lists")
        .await;
    assert_eq!(lists.status, 200, "{lists:?}");
    let sessions = cx.anonymous().with_cookie(pair(session)).get("/sessions").await;
    let users: Vec<&Value> = sessions
        .body
        .as_array()
        .expect("sessions")
        .iter()
        .map(|s| &s["userId"])
        .collect();
    assert!(
        users.iter().all(|u| *u == DISCORD_USER) && !users.is_empty(),
        "{sessions:?}"
    );
}

async fn sessions_lists_the_users_sessions_without_tokens(cx: TestContext) {
    let alice = user();
    let client = cx.signed_in(&alice).await;
    cx.signed_in(&alice).await;
    cx.signed_in(&user()).await;

    let response = client.get("/sessions").await;
    assert_eq!(response.status, 200, "{response:?}");
    let sessions = response.body.as_array().expect("array");
    assert_eq!(sessions.len(), 2, "{response:?}");
    for session in sessions {
        let mut keys: Vec<&String> = session.as_object().expect("object").keys().collect();
        keys.sort();
        assert_eq!(keys, ["expiration", "userId"]);
        assert_eq!(session["userId"], alice.as_str());
    }
}

async fn logout_ends_the_session(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let response = client.send(Method::POST, "/logout", None).await;
    assert_eq!(response.status, 204, "{response:?}");
    assert!(!response.headers.contains_key("location"), "{response:?}");
    assert!(response.set_cookie(COOKIE_NAME).expect("cleared").contains("Max-Age=0"));

    let after = client.get("/api/v1/todo-lists").await;
    assert_eq!(after.status, 401, "the stored session is gone: {after:?}");
}

async fn logout_without_a_session_succeeds(cx: TestContext) {
    let response = cx.anonymous().send(Method::POST, "/logout", None).await;
    assert_eq!(response.status, 204, "{response:?}");
}

/// A GET can't end the session, so another site can't sign the user out with a link or a top-level navigation.
async fn get_logout_does_not_end_the_session(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let response = client.get("/logout").await;
    assert_eq!(
        (response.status.as_u16(), response.header("allow")),
        (405, "POST"),
        "{response:?}"
    );

    let after = client.get("/api/v1/todo-lists").await;
    assert_eq!(after.status, 200, "the session is still there: {after:?}");
}

async fn sessions_near_expiry_are_refreshed(cx: TestContext) {
    let cookie = session_cookie(&cx.sessions(), &user(), TimeDelta::hours(2), Some(GOOD_REFRESH_TOKEN)).await;
    let response = cx
        .anonymous()
        .with_cookie(cookie.clone())
        .get("/api/v1/todo-lists")
        .await;
    assert_eq!(response.status, 200, "{response:?}");
    let reissued = response
        .set_cookie(COOKIE_NAME)
        .expect("cookie re-issued with the new expiry");
    // The jar percent-encodes the `/` between id and signature, and decodes it on the way back in.
    assert_eq!(pair(reissued).replace("%2F", "/"), cookie, "same session id");
}

async fn failed_refresh_requires_signing_in_again(cx: TestContext) {
    let cookie = session_cookie(&cx.sessions(), &user(), TimeDelta::hours(2), Some("revoked")).await;
    let response = cx.anonymous().with_cookie(cookie).get("/api/v1/todo-lists").await;
    assert_eq!(response.status, 401, "{response:?}");
}

/// A session with no refresh token can't be refreshed, but it's valid until it expires.
async fn session_without_a_refresh_token_is_used_until_it_expires(cx: TestContext) {
    let cookie = session_cookie(&cx.sessions(), &user(), TimeDelta::hours(2), None).await;
    let response = cx.anonymous().with_cookie(cookie).get("/api/v1/todo-lists").await;
    assert_eq!(response.status, 200, "{response:?}");
    assert!(
        response.set_cookie(COOKIE_NAME).is_none(),
        "not refreshed, so not re-issued: {response:?}"
    );
}

/// The session is still valid, so a Discord outage doesn't sign the user out: the next request tries again.
async fn refresh_that_cannot_reach_discord_keeps_the_session(cx: TestContext) {
    let cookie = session_cookie(&cx.sessions(), &user(), TimeDelta::hours(2), Some(REFRESH_OUTAGE_TOKEN)).await;
    let response = cx.anonymous().with_cookie(cookie).get("/api/v1/todo-lists").await;
    assert_eq!(response.status, 200, "{response:?}");
    assert!(
        response.set_cookie(COOKIE_NAME).is_none(),
        "not refreshed, so not re-issued: {response:?}"
    );
}

/// A 429 is Discord being unavailable, not refusing the refresh token: the session is kept.
async fn rate_limited_refresh_keeps_the_session(cx: TestContext) {
    let cookie = session_cookie(
        &cx.sessions(),
        &user(),
        TimeDelta::hours(2),
        Some(REFRESH_RATE_LIMITED_TOKEN),
    )
    .await;
    let response = cx.anonymous().with_cookie(cookie).get("/api/v1/todo-lists").await;
    assert_eq!(response.status, 200, "{response:?}");
    assert!(
        response.set_cookie(COOKIE_NAME).is_none(),
        "not refreshed, so not re-issued: {response:?}"
    );
}

/// Discord may already have replaced the refresh token when the client goes away, so the refresh still stores it.
async fn refresh_finishes_when_the_request_is_dropped(cx: TestContext) {
    let store = cx.sessions();
    let id = Uuid::new_v4().simple().to_string();
    let token = format!("dropped-{id}");
    let held = cx.held_refreshes.hold_then_grant(&token);
    store
        .write(&id, &session(&user(), &token, Utc::now() + TimeDelta::hours(2)))
        .await
        .expect("store session");
    let client = cx.anonymous().with_cookie(signed_cookie(&id));
    let request = tokio::spawn(async move { client.get("/api/v1/todo-lists").await });

    held.wait().await; // the refresh has reached Discord
    request.abort(); // the client goes away
    assert!(
        request.await.is_err_and(|error| error.is_cancelled()),
        "the request was dropped"
    );
    // Discord answers, unless the refresh was dropped with the request.
    let _ = tokio::time::timeout(Duration::from_secs(5), held.wait()).await;

    let mut stored = None;
    for _ in 0..50 {
        stored = store.read(&id).await.expect("read");
        if stored.as_ref().and_then(|s| s.refresh_token.as_deref()) == Some("discord-refresh") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let refresh_token = stored.and_then(|s| s.refresh_token);
    assert_eq!(
        refresh_token.as_deref(),
        Some("discord-refresh"),
        "the refreshed session is stored"
    );
}

fn session(user: &str, refresh_token: &str, expiration: DateTime<Utc>) -> UserSession {
    UserSession {
        user_id: user.to_owned(),
        access_token: "test-access".to_owned(),
        refresh_token: Some(refresh_token.to_owned()),
        expiration,
    }
}

/// A page's requests all refresh a session close to expiry. When Discord refuses all but the first, the others use
/// the session the first one stored, rather than signing the user out.
async fn refresh_refused_after_another_request_refreshed_keeps_the_session(cx: TestContext) {
    let store = cx.sessions();
    let user = user();
    let id = Uuid::new_v4().simple().to_string();
    let used_token = format!("used-{id}");
    let held = cx.held_refreshes.hold(&used_token);
    store
        .write(&id, &session(&user, &used_token, Utc::now() + TimeDelta::hours(2)))
        .await
        .expect("store session");
    let client = cx.anonymous().with_cookie(signed_cookie(&id));
    let request = tokio::spawn(async move { client.get("/api/v1/todo-lists").await });

    held.wait().await; // the refresh has reached Discord
    let rotated = session(&user, "rotated", Utc::now() + TimeDelta::days(7));
    store
        .write(&id, &rotated)
        .await
        .expect("the other request stores its refresh");
    held.wait().await; // Discord refuses the used token

    let response = request.await.expect("request");
    assert_eq!(response.status, 200, "{response:?}");
    assert!(
        response.set_cookie(COOKIE_NAME).is_some(),
        "cookie re-issued: {response:?}"
    );
    let stored = store.read(&id).await.expect("read").expect("still stored");
    assert!(stored == rotated, "the other request's session is kept");
}

/// A refresh stores its session only if the stored one is unchanged, so a logout while Discord answers holds.
async fn logout_during_a_refresh_holds(cx: TestContext) {
    let store = cx.sessions();
    let id = Uuid::new_v4().simple().to_string();
    let token = format!("logout-{id}");
    let held = cx.held_refreshes.hold_then_grant(&token);
    store
        .write(&id, &session(&user(), &token, Utc::now() + TimeDelta::hours(2)))
        .await
        .expect("store session");
    let client = cx.anonymous().with_cookie(signed_cookie(&id));
    let request = tokio::spawn(async move { client.get("/api/v1/todo-lists").await });

    held.wait().await; // the refresh has reached Discord
    store.invalidate(&id).await.expect("log out");
    held.wait().await; // Discord grants the refresh

    let response = request.await.expect("request");
    assert_eq!(response.status, 401, "{response:?}");
    assert!(
        response.set_cookie(COOKIE_NAME).is_none(),
        "the session isn't re-issued: {response:?}"
    );
    assert!(
        store.read(&id).await.expect("read").is_none(),
        "the refresh doesn't bring the session back"
    );
}

/// A refresh that finishes after another request stored its own refresh uses that session, not its own.
async fn refresh_finishing_after_another_uses_that_session(cx: TestContext) {
    let store = cx.sessions();
    let user = user();
    let id = Uuid::new_v4().simple().to_string();
    let token = format!("late-{id}");
    let held = cx.held_refreshes.hold_then_grant(&token);
    store
        .write(&id, &session(&user, &token, Utc::now() + TimeDelta::hours(2)))
        .await
        .expect("store session");
    let client = cx.anonymous().with_cookie(signed_cookie(&id));
    let request = tokio::spawn(async move { client.get("/api/v1/todo-lists").await });

    held.wait().await; // the refresh has reached Discord
    let other = session(&user, "other", Utc::now() + TimeDelta::days(7));
    store
        .write(&id, &other)
        .await
        .expect("the other request stores its refresh");
    held.wait().await; // Discord grants the refresh

    let response = request.await.expect("request");
    assert_eq!(response.status, 200, "{response:?}");
    let stored = store.read(&id).await.expect("read").expect("still stored");
    assert!(stored == other, "the other request's session is kept");
}

/// The user's session index expires with their last session, and a write prunes entries that have expired.
async fn session_index_expires_with_the_last_session(cx: TestContext) {
    let store = cx.sessions();
    let user = user();
    let key = format!("user:{user}:sessions");
    let mut redis = cx.redis();
    let () = redis
        .zadd(&key, "expired", (Utc::now() - TimeDelta::hours(1)).timestamp_millis())
        .await
        .expect("an expired entry");

    let mut write = async |expiration: DateTime<Utc>| {
        let id = Uuid::new_v4().simple().to_string();
        store
            .write(&id, &session(&user, "refresh", expiration))
            .await
            .expect("store session");
        let expires_at: i64 = redis::cmd("PEXPIRETIME")
            .arg(&key)
            .query_async(&mut redis)
            .await
            .expect("PEXPIRETIME");
        expires_at
    };
    let first = Utc::now() + TimeDelta::days(2);
    let later = Utc::now() + TimeDelta::days(5);
    let sooner = Utc::now() + TimeDelta::days(1);
    assert_eq!(
        write(first).await,
        first.timestamp_millis(),
        "expires with the only session"
    );
    assert_eq!(
        write(later).await,
        later.timestamp_millis(),
        "a later session extends it"
    );
    assert_eq!(
        write(sooner).await,
        later.timestamp_millis(),
        "a sooner one doesn't shorten it"
    );

    let members: Vec<String> = cx.redis().zrange(&key, 0, -1).await.expect("ZRANGE");
    assert_eq!(members.len(), 3, "{members:?}");
    assert!(!members.contains(&"expired".to_owned()), "the expired entry is pruned");
}
