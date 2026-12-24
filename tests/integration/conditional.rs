//! Versions, `ETag`s and `If-Match` on todo lists and todos, over HTTP.

use axum::http::Method;
use rust_service_template::core::authorization::{DELETE_TUPLES_KIND, Relation};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::http_support::{Client, TestResponse};
use crate::support::{Test, TestContext, tests, user};
use crate::todo_list_service::grant;

pub fn tests() -> Vec<Test> {
    tests!(
        list_versions_and_etags,
        list_update_with_a_matching_if_match_applies,
        list_update_with_a_stale_or_weak_if_match_is_412,
        malformed_if_match_is_400,
        concurrent_updates_with_one_etag_one_wins,
        list_delete_honours_if_match,
        if_match_on_a_missing_list_is_404,
        no_write_access_is_403_or_404_never_412,
        idempotent_replay_carries_the_stored_etag,
        todo_versions_and_etags,
        todo_update_keeps_the_completion_time,
        todo_update_and_delete_honour_if_match,
    )
}

const LISTS: &str = "/api/v1/todo-lists";
const IF_MATCH: &str = "if-match";

async fn create_list(client: &Client) -> TestResponse {
    client.post(LISTS, json!({"name": "Original"})).await
}

fn id(body: &Value) -> &str {
    body["id"].as_str().expect("id")
}

async fn update_list(client: &Client, list_id: &str, name: &str, if_match: Option<&str>) -> TestResponse {
    let headers: Vec<(&str, &str)> = if_match.map(|value| (IF_MATCH, value)).into_iter().collect();
    client
        .send_with(
            Method::PUT,
            &format!("{LISTS}/{list_id}"),
            &headers,
            Some(json!({"name": name})),
        )
        .await
}

async fn delete_with(client: &Client, path: &str, if_match: &str) -> TestResponse {
    client
        .send_with(Method::DELETE, path, &[(IF_MATCH, if_match)], None)
        .await
}

async fn create_todo(client: &Client, list_id: &str) -> Value {
    let response = client
        .post(&format!("{LISTS}/{list_id}/todos"), json!({"name": "Todo"}))
        .await;
    assert_eq!(response.status, 201, "{response:?}");
    assert_eq!(response.header("etag"), r#""1""#);
    response.body
}

async fn update_todo(client: &Client, path: &str, completed: bool, if_match: Option<&str>) -> TestResponse {
    let headers: Vec<(&str, &str)> = if_match.map(|value| (IF_MATCH, value)).into_iter().collect();
    client
        .send_with(
            Method::PUT,
            path,
            &headers,
            Some(json!({"name": "Todo", "completed": completed})),
        )
        .await
}

fn assert_precondition_failed(response: &TestResponse) {
    response.assert_problem(412, "precondition-failed");
    assert_eq!(response.body["title"], "Precondition Failed");
    assert_eq!(
        response.body["detail"],
        "Resource has changed since it was read; fetch it again and retry"
    );
    assert!(response.body.get("errors").is_none(), "{response:?}");
}

async fn list_versions_and_etags(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let created = create_list(&client).await;
    assert_eq!(created.status, 201, "{created:?}");
    assert_eq!(
        (created.header("etag"), &created.body["version"]),
        (r#""1""#, &json!(1))
    );
    let list_id = id(&created.body);
    assert_eq!(client.get(&format!("{LISTS}/{list_id}")).await.header("etag"), r#""1""#);

    let updated = update_list(&client, list_id, "Renamed", None).await;
    assert_eq!(updated.status, 200, "{updated:?}");
    assert_eq!(
        (updated.header("etag"), &updated.body["version"]),
        (r#""2""#, &json!(2))
    );
    assert_eq!(client.get(&format!("{LISTS}/{list_id}")).await.header("etag"), r#""2""#);
}

async fn list_update_with_a_matching_if_match_applies(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    for if_match in [r#""1""#, "*", r#""7", "1""#] {
        let list = create_list(&client).await.body;
        let response = update_list(&client, id(&list), "Renamed", Some(if_match)).await;
        assert_eq!(response.status, 200, "{if_match}: {response:?}");
        assert_eq!(response.body["name"], "Renamed");
    }
}

async fn list_update_with_a_stale_or_weak_if_match_is_412(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    for if_match in [r#""2""#, r#"W/"1""#] {
        let list = create_list(&client).await.body;
        assert_precondition_failed(&update_list(&client, id(&list), "Renamed", Some(if_match)).await);
        let current = client.get(&format!("{LISTS}/{}", id(&list))).await.body;
        assert_eq!((&current["name"], &current["version"]), (&json!("Original"), &json!(1)));
    }

    let list = create_list(&client).await.body;
    let first = update_list(&client, id(&list), "First", Some(r#""1""#)).await;
    assert_eq!(first.status, 200, "{first:?}");
    assert_precondition_failed(&update_list(&client, id(&list), "Second", Some(r#""1""#)).await);
    assert_eq!(
        client.get(&format!("{LISTS}/{}", id(&list))).await.body["name"],
        "First"
    );
}

async fn malformed_if_match_is_400(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let list = create_list(&client).await.body;
    let response = update_list(&client, id(&list), "Renamed", Some("1")).await;
    response.assert_problem(400, "bad-request");
    assert_eq!(
        response.body["errors"],
        json!([{"header": "If-Match", "code": "INVALID_FORMAT", "detail": "Has an invalid type or format."}])
    );
}

async fn concurrent_updates_with_one_etag_one_wins(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let list = create_list(&client).await.body;
    let (a, b) = tokio::join!(
        update_list(&client, id(&list), "A", Some(r#""1""#)),
        update_list(&client, id(&list), "B", Some(r#""1""#)),
    );
    let mut statuses = [a.status.as_u16(), b.status.as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 412]);
    assert_eq!(client.get(&format!("{LISTS}/{}", id(&list))).await.body["version"], 2);
}

async fn list_delete_honours_if_match(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let list = create_list(&client).await.body;
    let path = format!("{LISTS}/{}", id(&list));
    assert_eq!(update_list(&client, id(&list), "Renamed", None).await.status, 200);

    assert_precondition_failed(&delete_with(&client, &path, r#""1""#).await);
    assert_eq!(client.get(&path).await.status, 200);
    assert_eq!(cx.job_count(DELETE_TUPLES_KIND).await, 0);

    assert_eq!(delete_with(&client, &path, r#""2""#).await.status, 204);
    assert_eq!(client.get(&path).await.status, 404);
}

async fn if_match_on_a_missing_list_is_404(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let response = delete_with(&client, &format!("{LISTS}/{}", Uuid::new_v4()), "*").await;
    response.assert_problem(404, "not-found");
}

async fn no_write_access_is_403_or_404_never_412(cx: TestContext) {
    let owner = cx.signed_in(&user()).await;
    let other_user = user();
    let other = cx.signed_in(&other_user).await;
    let list = create_list(&owner).await.body;
    let list_id = id(&list);

    update_list(&other, list_id, "Renamed", Some(r#""9""#))
        .await
        .assert_problem(404, "not-found");

    grant(&cx, &other_user, Relation::Viewer, list_id.parse().expect("uuid")).await;
    update_list(&other, list_id, "Renamed", Some(r#""9""#))
        .await
        .assert_problem(403, "forbidden");
    delete_with(&other, &format!("{LISTS}/{list_id}"), r#""9""#)
        .await
        .assert_problem(403, "forbidden");
}

async fn idempotent_replay_carries_the_stored_etag(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let key = [("idempotency-key", "key-1")];
    let body = json!({"name": "Original"});
    let first = client.send_with(Method::POST, LISTS, &key, Some(body.clone())).await;
    assert_eq!((first.status.as_u16(), first.header("etag")), (201, r#""1""#));
    assert_eq!(update_list(&client, id(&first.body), "Renamed", None).await.status, 200);

    let replay = client.send_with(Method::POST, LISTS, &key, Some(body)).await;
    assert_eq!((replay.status.as_u16(), replay.header("etag")), (201, r#""1""#));

    let list = create_list(&client).await.body;
    let todos = format!("{LISTS}/{}/todos", id(&list));
    let todo_body = json!({"name": "Todo"});
    let key = [("idempotency-key", "key-2")];
    let first = client
        .send_with(Method::POST, &todos, &key, Some(todo_body.clone()))
        .await;
    assert_eq!(first.status, 201, "{first:?}");
    let replay = client.send_with(Method::POST, &todos, &key, Some(todo_body)).await;
    assert_eq!((replay.status.as_u16(), replay.header("etag")), (201, r#""1""#));
}

async fn todo_versions_and_etags(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let list = create_list(&client).await.body;
    let todo = create_todo(&client, id(&list)).await;
    assert_eq!(todo["version"], 1);
    let path = format!("{LISTS}/{}/todos/{}", id(&list), id(&todo));
    assert_eq!(client.get(&path).await.header("etag"), r#""1""#);

    let updated = update_todo(&client, &path, true, Some(r#""1""#)).await;
    assert_eq!(updated.status, 200, "{updated:?}");
    assert_eq!(
        (updated.header("etag"), &updated.body["version"]),
        (r#""2""#, &json!(2))
    );
    assert_eq!(client.get(&format!("{LISTS}/{}", id(&list))).await.body["version"], 1);
}

async fn todo_update_keeps_the_completion_time(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let list = create_list(&client).await.body;
    let todo = create_todo(&client, id(&list)).await;
    let path = format!("{LISTS}/{}/todos/{}", id(&list), id(&todo));
    let completed = update_todo(&client, &path, true, None).await.body;

    let again = update_todo(&client, &path, true, Some(r#""2""#)).await;
    assert_eq!(again.status, 200, "{again:?}");
    assert_eq!(again.body["completedAt"], completed["completedAt"]);
    assert_eq!(again.body["version"], 3);
}

async fn todo_update_and_delete_honour_if_match(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let list = create_list(&client).await.body;
    let todo = create_todo(&client, id(&list)).await;
    let path = format!("{LISTS}/{}/todos/{}", id(&list), id(&todo));
    assert_eq!(update_todo(&client, &path, true, None).await.status, 200);

    assert_precondition_failed(&update_todo(&client, &path, false, Some(r#""1""#)).await);
    let current = client.get(&path).await.body;
    assert_eq!((&current["completed"], &current["version"]), (&json!(true), &json!(2)));

    assert_precondition_failed(&delete_with(&client, &path, r#""1""#).await);
    assert_eq!(client.get(&path).await.status, 200);
    assert_eq!(delete_with(&client, &path, r#""2""#).await.status, 204);
    assert_eq!(client.get(&path).await.status, 404);
}
