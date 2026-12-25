//! `Idempotency-Key` on the two creates.

use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, header};
use rust_service_template::core::idempotency::{self, Idempotency, IdempotencyError, Key, Outcome, Response};
use rust_service_template::core::jobs::JobHandler;
use serde_json::json;
use uuid::Uuid;

use crate::http_support::{Client, TestResponse};
use crate::support::{Test, TestContext, tests, user};

pub fn tests() -> Vec<Test> {
    tests![
        without_a_key_every_request_creates,
        retry_replays_the_first_response,
        todo_create_replays,
        key_reused_for_another_request_is_422,
        keys_are_scoped_to_their_user,
        failed_request_is_not_remembered,
        concurrent_requests_create_once,
        waits_for_the_transaction_holding_the_key,
        expired_key_is_taken_over_and_purged,
        purge_deletes_more_than_one_batch,
        purge_keeps_a_key_taken_over_while_it_waited,
        key_length_is_validated,
    ]
}

const LISTS: &str = "/api/v1/todo-lists";
const GROCERIES: &str = r#"{"name":"Groceries"}"#;

/// Posts `body` as sent, with `key` as the `Idempotency-Key` unless it's `None`.
async fn post(client: &Client, path: &str, body: &str, key: Option<&str>) -> TestResponse {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(key) = key {
        request = request.header(idempotency::HEADER, key);
    }
    client
        .request(request.body(Body::from(body.to_owned())).expect("valid request"))
        .await
}

fn id(response: &TestResponse) -> String {
    assert_eq!(response.status, 201, "{response:?}");
    response.body["id"].as_str().expect("id").to_owned()
}

fn todos_path(list_id: &str) -> String {
    format!("{LISTS}/{list_id}/todos")
}

async fn count(cx: &TestContext, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(&cx.pool)
        .await
        .expect("count")
}

/// Makes `key` older than the default 24-hour TTL.
async fn expire(cx: &TestContext, key: &str) {
    sqlx::query("UPDATE idempotency_key SET created_at = now() - interval '25 hours' WHERE key = $1")
        .bind(key)
        .execute(&cx.pool)
        .await
        .expect("expire");
}

fn assert_key_reused(response: &TestResponse) {
    response.assert_problem(422, "idempotency-key-reused");
    assert_eq!(
        response.body["errors"],
        json!([{
            "header": "Idempotency-Key",
            "code": "IDEMPOTENCY_KEY_REUSED",
            "detail": "Was already used for a different request.",
        }]),
        "{response:?}"
    );
}

async fn without_a_key_every_request_creates(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    id(&post(&client, LISTS, GROCERIES, None).await);
    id(&post(&client, LISTS, GROCERIES, None).await);
    assert_eq!(count(&cx, "todo_list").await, 2);
}

async fn retry_replays_the_first_response(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let first = post(&client, LISTS, GROCERIES, Some("key-1")).await;
    id(&first);

    let retry = post(&client, LISTS, GROCERIES, Some("key-1")).await;

    assert_eq!((retry.status, &retry.raw), (first.status, &first.raw), "{retry:?}");
    assert_eq!(count(&cx, "todo_list").await, 1);
}

async fn todo_create_replays(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let list_id = id(&post(&client, LISTS, GROCERIES, None).await);

    let first = post(&client, &todos_path(&list_id), r#"{"name":"Milk"}"#, Some("key-1")).await;
    let retry = post(&client, &todos_path(&list_id), r#"{"name":"Milk"}"#, Some("key-1")).await;

    id(&first);
    assert_eq!((retry.status, &retry.raw), (first.status, &first.raw), "{retry:?}");
    assert_eq!(count(&cx, "todo").await, 1);
}

async fn key_reused_for_another_request_is_422(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let list_id = id(&post(&client, LISTS, GROCERIES, Some("key-1")).await);

    assert_key_reused(&post(&client, LISTS, r#"{"name":"Hardware"}"#, Some("key-1")).await);
    assert_key_reused(&post(&client, &todos_path(&list_id), GROCERIES, Some("key-1")).await);
    assert_eq!(count(&cx, "todo_list").await, 1);
}

async fn keys_are_scoped_to_their_user(cx: TestContext) {
    let first = id(&post(&cx.signed_in(&user()).await, LISTS, GROCERIES, Some("key-1")).await);
    let second = id(&post(&cx.signed_in(&user()).await, LISTS, GROCERIES, Some("key-1")).await);

    assert_ne!(first, second);
    assert_eq!(count(&cx, "todo_list").await, 2);
}

async fn failed_request_is_not_remembered(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let gone = id(&post(&client, LISTS, GROCERIES, None).await);
    let list_id = id(&post(&client, LISTS, r#"{"name":"Hardware"}"#, None).await);
    // Only the row: its tuples stay, so the permission check passes, the key is claimed, and the insert fails.
    sqlx::query("DELETE FROM todo_list WHERE id = $1")
        .bind(Uuid::parse_str(&gone).expect("id"))
        .execute(&cx.pool)
        .await
        .expect("delete");

    let failed = post(&client, &todos_path(&gone), r#"{"name":"Milk"}"#, Some("key-1")).await;
    assert_eq!(failed.status, 404, "{failed:?}");
    assert_eq!(count(&cx, "idempotency_key").await, 0);
    // A remembered key would make this, another path, a reused key.
    id(&post(&client, &todos_path(&list_id), r#"{"name":"Milk"}"#, Some("key-1")).await);
    assert_eq!(count(&cx, "todo").await, 1);
}

async fn concurrent_requests_create_once(cx: TestContext) {
    let client = cx.signed_in(&user()).await;

    let (first, second) = tokio::join!(
        post(&client, LISTS, GROCERIES, Some("key-1")),
        post(&client, LISTS, GROCERIES, Some("key-1")),
    );

    id(&first);
    assert_eq!((second.status, &second.raw), (first.status, &first.raw), "{second:?}");
    assert_eq!(count(&cx, "todo_list").await, 1);
}

/// The second request's claim blocks on the key the first transaction holds, then replays its response.
async fn waits_for_the_transaction_holding_the_key(cx: TestContext) {
    let store = Idempotency::new(Duration::from_hours(1));
    let request = idempotency::Request {
        key: Key {
            user_id: user(),
            key: "key-1".to_owned(),
            fingerprint: "fingerprint".to_owned(),
        },
        status: 201,
        encode: |value: &String| serde_json::to_string(value),
    };
    let create = async |value: &str, hold: Duration| {
        let mut tx = cx.pool.begin().await.expect("begin");
        let outcome = store
            .run(&mut tx, Some(&request), async |_| -> Result<String, IdempotencyError> {
                tokio::time::sleep(hold).await;
                Ok(value.to_owned())
            })
            .await
            .expect("run");
        tx.commit().await.expect("commit");
        outcome
    };

    let (first, second) = tokio::join!(create("first", Duration::from_secs(1)), async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        create("second", Duration::ZERO).await
    });

    assert_eq!(first, Outcome::Created("first".to_owned()));
    let stored = Response {
        status: 201,
        body: r#""first""#.to_owned(),
    };
    assert_eq!(second, Outcome::Replayed(stored));
}

async fn expired_key_is_taken_over_and_purged(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let first = id(&post(&client, LISTS, GROCERIES, Some("old")).await);
    id(&post(&client, LISTS, GROCERIES, Some("live")).await);
    expire(&cx, "old").await;

    let again = id(&post(&client, LISTS, GROCERIES, Some("old")).await);
    assert_ne!(first, again);

    expire(&cx, "old").await;
    cx.run_due_jobs().await;

    let keys: Vec<String> = sqlx::query_scalar("SELECT key FROM idempotency_key")
        .fetch_all(&cx.pool)
        .await
        .expect("keys");
    assert_eq!(keys, ["live"]);
}

async fn purge_deletes_more_than_one_batch(cx: TestContext) {
    // 2,500 expired keys: more than two batches. Plus one live key, which stays.
    sqlx::query(
        "INSERT INTO idempotency_key (user_id, key, fingerprint, created_at)
         SELECT 'purge-user', 'expired-' || n, 'f', now() - interval '25 hours' FROM generate_series(1, 2500) AS n
         UNION ALL SELECT 'purge-user', 'live', 'f', now()",
    )
    .execute(&cx.pool)
    .await
    .expect("insert");

    idempotency::PurgeJobHandler::new(cx.pool.clone(), Duration::from_hours(24))
        .handle(serde_json::Value::Null)
        .await
        .expect("purge");

    let keys: Vec<String> = sqlx::query_scalar("SELECT key FROM idempotency_key")
        .fetch_all(&cx.pool)
        .await
        .expect("keys");
    assert_eq!(keys, ["live"]);
}

async fn key_length_is_validated(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    for key in [String::new(), "k".repeat(256)] {
        let response = post(&client, LISTS, GROCERIES, Some(&key)).await;
        response.assert_problem(400, "bad-request");
        assert_eq!(
            response.body["errors"],
            json!([{
                "header": "Idempotency-Key",
                "code": "INVALID_SIZE",
                "detail": "Does not meet the length constraint.",
            }]),
            "{response:?}"
        );
    }
    assert_eq!(count(&cx, "todo_list").await, 0);
}

/// The purge's batch is chosen before it waits on a row's lock. A key a request takes over meanwhile stays.
async fn purge_keeps_a_key_taken_over_while_it_waited(cx: TestContext) {
    sqlx::query(
        "INSERT INTO idempotency_key (user_id, key, fingerprint, created_at)
         VALUES ('purge-user', 'taken', 'f', now() - interval '25 hours')",
    )
    .execute(&cx.pool)
    .await
    .expect("insert");

    let mut take_over = cx.pool.begin().await.expect("begin");
    sqlx::query("UPDATE idempotency_key SET created_at = now() WHERE key = 'taken'")
        .execute(&mut *take_over)
        .await
        .expect("take over");
    let purge = idempotency::PurgeJobHandler::new(cx.pool.clone(), Duration::from_hours(24));
    let purging = tokio::spawn(async move { purge.handle(serde_json::Value::Null).await });
    cx.wait_until_blocked("DELETE FROM idempotency_key").await;
    take_over.commit().await.expect("commit");
    purging.await.expect("purge task").expect("purge");

    assert_eq!(count(&cx, "idempotency_key").await, 1, "the key taken over stays");
}
