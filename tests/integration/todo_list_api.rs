//! `/api/v1/todo-lists` over HTTP: status codes, Problem Details, sessions and sharing.

use axum::body::Body;
use axum::http::{Method, Request};
use rust_service_template::core::authorization::{DELETE_TUPLES_KIND, Relation};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::http_support::Client;
use crate::support::{Test, TestContext, tests, user};
use crate::todo_list_service::grant;

pub fn tests() -> Vec<Test> {
    tests!(
        creates_a_list,
        schema_violations_are_400,
        no_or_forged_session_is_401,
        lists_are_paged,
        lists_created_together_page_in_one_order,
        paging_bounds_are_400,
        unknown_and_malformed_ids_are_404,
        only_canonical_ids_are_accepted,
        another_users_list_is_404,
        update_clears_description_with_null,
        delete_removes_the_list_and_its_todos,
        shared_lists_are_listed_and_viewers_cant_write,
        unknown_routes_are_problem_404,
        request_ids_are_echoed,
        wrong_methods_are_problem_405,
        request_bodies_are_capped,
        cors_allows_the_configured_origins,
    )
}

const LISTS: &str = "/api/v1/todo-lists";

async fn create(client: &Client, body: Value) -> Value {
    let response = client.post(LISTS, body).await;
    assert_eq!(response.status, 201, "{response:?}");
    response.body
}

fn list_path(list: &Value) -> String {
    format!("{LISTS}/{}", list["id"].as_str().expect("id"))
}

async fn creates_a_list(cx: TestContext) {
    let alice = user();
    let client = cx.signed_in(&alice).await;
    let list = create(&client, json!({"name": "Groceries", "description": "Weekly"})).await;
    assert_eq!(
        (list["name"].as_str(), list["description"].as_str()),
        (Some("Groceries"), Some("Weekly"))
    );
    assert_eq!(list["createdBy"], alice.as_str());

    let without = create(&client, json!({"name": "Errands"})).await;
    assert!(without.get("description").is_none(), "{without}");
}

/// Asserts a contract-violation 400 with exactly one error item, `item`.
fn assert_violation(response: &crate::http_support::TestResponse, item: &Value) {
    response.assert_problem(400, "bad-request");
    assert_eq!(
        response.body["detail"],
        "The request doesn't match the API specification"
    );
    assert_eq!(response.body["errors"], json!([item]), "{response:?}");
}

fn body_error(pointer: &str, code: &str, detail: &str) -> Value {
    json!({"pointer": pointer, "code": code, "detail": detail})
}

fn parameter_error(parameter: &str, code: &str, detail: &str) -> Value {
    json!({"parameter": parameter, "code": code, "detail": detail})
}

async fn schema_violations_are_400(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let invalid = "Has an invalid type or format.";
    for (body, item) in [
        (
            json!({"name": ""}),
            body_error("/name", "INVALID_SIZE", "Does not meet the length constraint."),
        ),
        (json!({}), body_error("/name", "FIELD_REQUIRED", "Is required.")),
        (json!({"name": 5}), body_error("/name", "INVALID_FORMAT", invalid)),
        (json!({"name": null}), body_error("/name", "INVALID_FORMAT", invalid)),
        (json!([]), body_error("", "INVALID_FORMAT", invalid)),
        (
            json!({"name": "x".repeat(256)}),
            body_error("/name", "INVALID_SIZE", "Does not meet the length constraint."),
        ),
        // The generator validates a nullable string as `anyOf: [string, null]` and reports only the `anyOf`, so an
        // empty description is a generic violation rather than a length one (openapi-to-rust#142).
        (
            json!({"name": "ok", "description": ""}),
            body_error("/description", "GENERIC_VALIDATION_ERROR", "Is invalid."),
        ),
    ] {
        assert_violation(&client.post(LISTS, body).await, &item);
    }

    let request = Request::post(LISTS)
        .header("content-type", "application/json")
        .body(Body::from(r#"{"name":"#))
        .expect("request");
    let unparsable = body_error("", "REQUEST_DESERIALIZATION_ERROR", "Could not be parsed as JSON.");
    assert_violation(&client.request(request).await, &unparsable);
}

async fn no_or_forged_session_is_401(cx: TestContext) {
    for client in [
        cx.anonymous(),
        cx.anonymous()
            .with_cookie(format!("{}=abc/00", crate::http_support::COOKIE_NAME)),
    ] {
        client.get(LISTS).await.assert_problem(401, "unauthorized");
    }
}

async fn lists_are_paged(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    for name in ["a", "b", "c"] {
        create(&client, json!({"name": name})).await;
    }
    let page = client.get(&format!("{LISTS}?pageSize=2&page=2")).await;
    assert_eq!(page.status, 200, "{page:?}");
    assert_eq!(page.body["data"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        page.body["pagination"],
        json!({"page": 2, "pageSize": 2, "totalPages": 2, "totalRows": 3})
    );

    let defaults = client.get(LISTS).await;
    assert_eq!(defaults.body["pagination"]["pageSize"], 20);

    // A page past the last is empty, however far past.
    for path in [LISTS, "/api/v1/todos"] {
        for far_page in ["2147483647", "4294967296", "9223372036854775807"] {
            let far = client.get(&format!("{path}?pageSize=2&page={far_page}")).await;
            assert_eq!(far.status, 200, "{path} page {far_page}: {far:?}");
            assert_eq!(far.body["data"], json!([]), "{path} page {far_page}: {far:?}");
        }
    }
    let far = client.get(&format!("{LISTS}?pageSize=2&page=2147483647")).await;
    assert_eq!(far.body["pagination"]["totalPages"], 2, "{far:?}");
}

/// Rows with the same `created_at` (made in one transaction, say) are ordered by id, so paging neither repeats
/// nor skips them.
async fn lists_created_together_page_in_one_order(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let mut ids = Vec::new();
    for name in ["a", "b", "c", "d", "e"] {
        ids.push(
            create(&client, json!({"name": name})).await["id"]
                .as_str()
                .expect("id")
                .to_owned(),
        );
    }
    sqlx::query("UPDATE todo_list SET created_at = '2026-01-01T00:00:00Z'")
        .execute(&cx.pool)
        .await
        .expect("same created_at");

    let mut paged = Vec::new();
    for page in 1..=3 {
        let response = client.get(&format!("{LISTS}?pageSize=2&page={page}")).await;
        for list in response.body["data"].as_array().expect("data") {
            paged.push(list["id"].as_str().expect("id").to_owned());
        }
    }
    ids.sort();
    assert_eq!(paged, ids);
}

async fn paging_bounds_are_400(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let (small, large) = ("Is below the minimum.", "Is above the maximum.");
    for (query, item) in [
        ("pageSize=0", parameter_error("pageSize", "VALUE_TOO_SMALL", small)),
        ("pageSize=101", parameter_error("pageSize", "VALUE_TOO_LARGE", large)),
        ("page=0", parameter_error("page", "VALUE_TOO_SMALL", small)),
    ] {
        assert_violation(&client.get(&format!("{LISTS}?{query}")).await, &item);
    }
    // The generated router parses the query string as a whole, so it can't name the parameter.
    assert_violation(
        &client.get(&format!("{LISTS}?page=abc")).await,
        &json!({"code": "INVALID_FORMAT", "detail": "Has an invalid type or format."}),
    );
}

async fn unknown_and_malformed_ids_are_404(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let unknown = Uuid::new_v4();
    let response = client.get(&format!("{LISTS}/{unknown}")).await;
    response.assert_problem(404, "not-found");
    assert_eq!(
        response.body["detail"],
        format!("Todo list not found: listId={unknown}")
    );

    let malformed = client.get(&format!("{LISTS}/not-a-uuid")).await;
    malformed.assert_problem(404, "not-found");
    assert_eq!(malformed.body["detail"], "Todo list not found: listId=not-a-uuid");

    client
        .put(&format!("{LISTS}/{unknown}"), json!({"name": "x"}))
        .await
        .assert_problem(404, "not-found");
    client
        .delete(&format!("{LISTS}/{unknown}"))
        .await
        .assert_problem(404, "not-found");
    assert_eq!(
        cx.job_count(DELETE_TUPLES_KIND).await,
        0,
        "a failed delete enqueues nothing"
    );
}

async fn another_users_list_is_404(cx: TestContext) {
    let list = create(&cx.signed_in(&user()).await, json!({"name": "Private"})).await;
    let other = cx.signed_in(&user()).await;
    other.get(&list_path(&list)).await.assert_problem(404, "not-found");
}

async fn update_clears_description_with_null(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let list = create(&client, json!({"name": "Before", "description": "Old"})).await;
    let updated = client
        .put(&list_path(&list), json!({"name": "After", "description": null}))
        .await;
    assert_eq!(updated.status, 200, "{updated:?}");
    assert_eq!(updated.body["name"], "After");
    assert!(
        updated.body.get("description").is_none_or(Value::is_null),
        "{updated:?}"
    );
}

async fn delete_removes_the_list_and_its_todos(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let list = create(&client, json!({"name": "Doomed"})).await;
    let todo = client
        .post(&format!("{}/todos", list_path(&list)), json!({"name": "t"}))
        .await;
    assert_eq!(todo.status, 201, "{todo:?}");

    let deleted = client.delete(&list_path(&list)).await;
    assert_eq!(deleted.status, 204, "{deleted:?}");
    client.get(&list_path(&list)).await.assert_problem(404, "not-found");
    let todos = client.get("/api/v1/todos").await;
    assert_eq!(todos.body["data"], json!([]), "{todos:?}");
}

async fn shared_lists_are_listed_and_viewers_cant_write(cx: TestContext) {
    let (owner, viewer) = (user(), user());
    let list = create(&cx.signed_in(&owner).await, json!({"name": "Shared"})).await;
    let id: Uuid = list["id"].as_str().and_then(|id| id.parse().ok()).expect("uuid");
    grant(&cx, &viewer, Relation::Viewer, id).await;

    let client = cx.signed_in(&viewer).await;
    let lists = client.get(LISTS).await;
    assert_eq!(lists.body["data"][0]["id"], list["id"], "{lists:?}");
    assert_eq!(client.get(&list_path(&list)).await.status, 200);

    let update = client.put(&list_path(&list), json!({"name": "Mine now"})).await;
    update.assert_problem(403, "forbidden");
    assert_eq!(
        update.body["detail"],
        format!("Forbidden: missing 'can_write' on listId={id}")
    );
    client.delete(&list_path(&list)).await.assert_problem(403, "forbidden");
}

async fn unknown_routes_are_problem_404(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    client
        .get("/api/v1/nothing-here")
        .await
        .assert_problem(404, "not-found");
    // A trailing slash makes another path, not another method's.
    client.get(&format!("{LISTS}/")).await.assert_problem(404, "not-found");
    client
        .send(Method::DELETE, &format!("{LISTS}/{}/", Uuid::new_v4()), None)
        .await
        .assert_problem(404, "not-found");
}

async fn request_ids_are_echoed(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let generated = client.get(LISTS).await;
    assert_eq!(generated.header("x-request-id").len(), 32);

    let request = Request::get(format!("{LISTS}/{}", Uuid::nil()))
        .header("x-request-id", "trace-me.1")
        .body(Body::empty())
        .expect("request");
    let response = client.request(request).await;
    assert_eq!(response.header("x-request-id"), "trace-me.1");
    assert_eq!(response.body["instance"], "urn:request:trace-me.1");

    let request = Request::get(LISTS)
        .header("x-request-id", "a+b/c=")
        .body(Body::empty())
        .expect("request");
    assert_eq!(client.request(request).await.header("x-request-id"), "a+b/c=");

    let request = Request::get(LISTS)
        .header("x-request-id", "no spaces")
        .body(Body::empty())
        .expect("request");
    assert_ne!(client.request(request).await.header("x-request-id"), "no spaces");
}

async fn only_canonical_ids_are_accepted(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let list = create(&client, json!({"name": "Ids"})).await;
    let id: Uuid = list["id"].as_str().expect("id").parse().expect("uuid");

    let upper = id.hyphenated().to_string().to_uppercase();
    assert_eq!(client.get(&format!("{LISTS}/{upper}")).await.status, 200);
    for other in [id.simple().to_string(), id.braced().to_string(), id.urn().to_string()] {
        let response = client.get(&format!("{LISTS}/{other}")).await;
        response.assert_problem(404, "not-found");
    }
}

async fn request_bodies_are_capped(cx: TestContext) {
    const LIMIT: usize = 1024 * 1024;
    let client = cx.signed_in(&user()).await;
    let body = |name_length: usize| format!(r#"{{"name":"{}"}}"#, "a".repeat(name_length));
    let post = |body: Body, length: Option<usize>| {
        let request = Request::post(LISTS).header("content-type", "application/json");
        let request = match length {
            Some(length) => request.header("content-length", length),
            None => request,
        };
        request.body(body).expect("request")
    };

    let over = body(LIMIT);
    let declared = client.request(post(Body::from(over.clone()), Some(over.len()))).await;
    declared.assert_problem(413, "bad-request");
    assert_eq!(declared.body["detail"], "Request body too large");

    // Without a Content-Length the body is cut off as it's read.
    client
        .request(post(Body::from(over), None))
        .await
        .assert_problem(413, "bad-request");

    // At the limit the body is read, and the name's length is what's wrong.
    let at_limit = body(LIMIT - r#"{"name":""}"#.len());
    let response = client
        .request(post(Body::from(at_limit.clone()), Some(at_limit.len())))
        .await;
    assert_violation(
        &response,
        &body_error("/name", "INVALID_SIZE", "Does not meet the length constraint."),
    );
}

async fn wrong_methods_are_problem_405(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let response = client.send(Method::PATCH, LISTS, None).await;
    response.assert_problem(405, "bad-request");
    assert_eq!(response.header("allow"), "GET,HEAD,POST");
}

async fn cors_allows_the_configured_origins(cx: TestContext) {
    let preflight = |origin: &str| {
        Request::options(LISTS)
            .header("origin", origin)
            .header("access-control-request-method", "PUT")
            .header(
                "access-control-request-headers",
                "content-type,idempotency-key,if-match,x-request-id",
            )
            .body(Body::empty())
            .expect("request")
    };
    let client = cx.anonymous();
    let response = client.request(preflight("http://localhost:5173")).await;
    assert_eq!(
        response.header("access-control-allow-origin"),
        "http://localhost:5173",
        "{response:?}"
    );
    assert_eq!(
        response.header("access-control-allow-credentials"),
        "true",
        "{response:?}"
    );
    assert!(
        response.header("access-control-allow-methods").contains("PUT"),
        "{response:?}"
    );
    assert_eq!(
        response.header("access-control-allow-headers"),
        "content-type,authorization,if-match,idempotency-key,x-request-id",
        "{response:?}"
    );
    // The same host over the other scheme isn't allowed.
    let https = client.request(preflight("https://localhost:5173")).await;
    assert_eq!(https.header("access-control-allow-origin"), "", "{https:?}");
    let other = client.request(preflight("https://evil.example")).await;
    assert_eq!(other.header("access-control-allow-origin"), "", "{other:?}");

    // An allowed origin can read the ETag and the request id.
    let request = Request::get("/health/live")
        .header("origin", "http://localhost:5173")
        .body(Body::empty())
        .expect("request");
    let response = client.request(request).await;
    assert_eq!(
        response.header("access-control-expose-headers"),
        "etag,x-request-id",
        "{response:?}"
    );

    // A request from another origin is served, without CORS headers: the browser enforces CORS.
    let request = Request::get("/health/live")
        .header("origin", "https://evil.example")
        .body(Body::empty())
        .expect("request");
    let response = client.request(request).await;
    assert_eq!(response.status, 200, "{response:?}");
    assert_eq!(response.header("access-control-allow-origin"), "", "{response:?}");
}
