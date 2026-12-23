//! `/api/v1/todo-lists` over HTTP: status codes, Problem Details, sessions and sharing.

use axum::body::Body;
use axum::http::{Method, Request};
use rust_service_template::core::authorization::Relation;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::http_support::Client;
use crate::support::{Test, TestContext, tests, user};
use crate::todo_list_service::grant;

pub fn tests() -> Vec<Test> {
    tests!(
        creates_a_list,
        schema_violations_are_400,
        service_validation_is_422,
        no_or_forged_session_is_401,
        lists_are_paged,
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
        cors_allows_the_configured_hosts,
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

async fn service_validation_is_422(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let long = client.post(LISTS, json!({"name": "x".repeat(256)})).await;
    long.assert_problem(422, "unprocessable-entity");
    assert_eq!(long.body["detail"], "Request validation failed");
    assert_eq!(
        long.body["errors"],
        json!([body_error("/name", "INVALID_SIZE", "Must have at most 255 characters.")])
    );

    let blank = client.post(LISTS, json!({"name": "ok", "description": ""})).await;
    blank.assert_problem(422, "unprocessable-entity");
    assert_eq!(
        blank.body["errors"],
        json!([body_error(
            "/description",
            "INVALID_SIZE",
            "Must have at least 1 character."
        )])
    );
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
    assert_eq!(response.status, 422, "{response:?}");
}

async fn wrong_methods_are_problem_405(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let response = client.send(Method::PATCH, LISTS, None).await;
    response.assert_problem(405, "bad-request");
    assert_eq!(response.header("allow"), "GET,HEAD,POST");
}

async fn cors_allows_the_configured_hosts(cx: TestContext) {
    let preflight = |origin: &str| {
        Request::options(LISTS)
            .header("origin", origin)
            .header("access-control-request-method", "PUT")
            .body(Body::empty())
            .expect("request")
    };
    let client = cx.anonymous();
    for origin in ["http://localhost:5173", "https://localhost:5173"] {
        let response = client.request(preflight(origin)).await;
        assert_eq!(response.header("access-control-allow-origin"), origin, "{response:?}");
        assert_eq!(
            response.header("access-control-allow-credentials"),
            "true",
            "{response:?}"
        );
        assert!(
            response.header("access-control-allow-methods").contains("PUT"),
            "{response:?}"
        );
    }
    let other = client.request(preflight("https://evil.example")).await;
    assert_eq!(other.header("access-control-allow-origin"), "", "{other:?}");

    // A request from another origin is served, without CORS headers: the browser enforces CORS.
    let request = Request::get("/health")
        .header("origin", "https://evil.example")
        .body(Body::empty())
        .expect("request");
    let response = client.request(request).await;
    assert_eq!(response.status, 200, "{response:?}");
    assert_eq!(response.header("access-control-allow-origin"), "", "{response:?}");
}
