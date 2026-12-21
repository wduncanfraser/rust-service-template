//! `/api/v1/todo-lists/{listId}/todos` and `/api/v1/todos` over HTTP.

use serde_json::{Value, json};
use uuid::Uuid;

use crate::http_support::Client;
use crate::support::{Test, TestContext, tests, user};

pub fn tests() -> Vec<Test> {
    tests!(
        creates_and_gets_a_todo,
        create_rejects_bad_names_and_unknown_lists,
        a_todo_is_only_reachable_through_its_list,
        update_completes_and_uncompletes,
        update_requires_completed,
        delete_removes_the_todo,
        listings_filter_by_completion,
    )
}

async fn new_list(client: &Client) -> String {
    let response = client.post("/api/v1/todo-lists", json!({"name": "List"})).await;
    assert_eq!(response.status, 201, "{response:?}");
    format!("/api/v1/todo-lists/{}/todos", response.body["id"].as_str().expect("id"))
}

async fn new_todo(client: &Client, todos: &str, name: &str) -> Value {
    let response = client.post(todos, json!({"name": name})).await;
    assert_eq!(response.status, 201, "{response:?}");
    response.body
}

fn todo_path(todos: &str, todo: &Value) -> String {
    format!("{todos}/{}", todo["id"].as_str().expect("id"))
}

async fn creates_and_gets_a_todo(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let todos = new_list(&client).await;
    let todo = new_todo(&client, &todos, "Milk").await;
    assert_eq!(
        (todo["name"].as_str(), todo["completed"].as_bool()),
        (Some("Milk"), Some(false))
    );

    let fetched = client.get(&todo_path(&todos, &todo)).await;
    assert_eq!(fetched.status, 200, "{fetched:?}");
    assert_eq!(fetched.body["id"], todo["id"]);
}

async fn create_rejects_bad_names_and_unknown_lists(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let todos = new_list(&client).await;
    client
        .post(&todos, json!({"name": ""}))
        .await
        .assert_problem(400, "bad-request");
    client.post(&todos, json!({})).await.assert_problem(400, "bad-request");
    client
        .post(&todos, json!({"name": "x".repeat(256)}))
        .await
        .assert_problem(422, "unprocessable-entity");

    let unknown = Uuid::new_v4();
    let response = client
        .post(&format!("/api/v1/todo-lists/{unknown}/todos"), json!({"name": "x"}))
        .await;
    response.assert_problem(404, "not-found");
    assert_eq!(
        response.body["detail"],
        format!("Todo list not found: listId={unknown}")
    );
}

async fn a_todo_is_only_reachable_through_its_list(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let (first, second) = (new_list(&client).await, new_list(&client).await);
    let todo = new_todo(&client, &first, "Here").await;
    let response = client.get(&todo_path(&second, &todo)).await;
    response.assert_problem(404, "not-found");

    let malformed = client.get(&format!("{first}/not-a-uuid")).await;
    malformed.assert_problem(404, "not-found");
    assert_eq!(malformed.body["detail"], "Todo not found: todoId=not-a-uuid");
}

async fn update_completes_and_uncompletes(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let todos = new_list(&client).await;
    let todo = new_todo(&client, &todos, "Task").await;
    let path = todo_path(&todos, &todo);

    let done = client.put(&path, json!({"name": "Task", "completed": true})).await;
    assert_eq!(done.status, 200, "{done:?}");
    assert_eq!(done.body["completed"], true);
    let completed_at = done.body["completedAt"].clone();
    assert!(completed_at.is_string(), "{done:?}");

    let again = client.put(&path, json!({"name": "Renamed", "completed": true})).await;
    assert_eq!(again.body["completedAt"], completed_at, "completion time is kept");

    let undone = client.put(&path, json!({"name": "Renamed", "completed": false})).await;
    assert_eq!(undone.body["completed"], false);
    assert!(undone.body.get("completedAt").is_none_or(Value::is_null), "{undone:?}");
}

async fn update_requires_completed(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let todos = new_list(&client).await;
    let todo = new_todo(&client, &todos, "Task").await;
    client
        .put(&todo_path(&todos, &todo), json!({"name": "Task"}))
        .await
        .assert_problem(400, "bad-request");
    let unknown = format!("{todos}/{}", Uuid::new_v4());
    client
        .put(&unknown, json!({"name": "x", "completed": true}))
        .await
        .assert_problem(404, "not-found");
}

async fn delete_removes_the_todo(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let todos = new_list(&client).await;
    let todo = new_todo(&client, &todos, "Gone").await;
    assert_eq!(client.delete(&todo_path(&todos, &todo)).await.status, 204);
    client
        .get(&todo_path(&todos, &todo))
        .await
        .assert_problem(404, "not-found");
}

async fn listings_filter_by_completion(cx: TestContext) {
    let client = cx.signed_in(&user()).await;
    let (first, second) = (new_list(&client).await, new_list(&client).await);
    let done = new_todo(&client, &first, "Done").await;
    client
        .put(&todo_path(&first, &done), json!({"name": "Done", "completed": true}))
        .await;
    new_todo(&client, &first, "Open").await;
    new_todo(&client, &second, "Elsewhere").await;

    let names = |response: &crate::http_support::TestResponse| -> Vec<String> {
        response.body["data"]
            .as_array()
            .expect("data")
            .iter()
            .map(|t| t["name"].as_str().expect("name").to_owned())
            .collect()
    };
    let mut all = names(&client.get("/api/v1/todos").await);
    all.sort();
    assert_eq!(all, ["Done", "Elsewhere", "Open"]);
    assert_eq!(names(&client.get(&format!("{first}?completed=true")).await), ["Done"]);
    assert_eq!(
        names(&client.get("/api/v1/todos?completed=false&pageSize=1&page=2").await).len(),
        1
    );
    client
        .get("/api/v1/todos?pageSize=500")
        .await
        .assert_problem(400, "bad-request");
}
