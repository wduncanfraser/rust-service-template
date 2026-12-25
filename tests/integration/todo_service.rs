//! `TodoService` against Postgres and OpenFGA.

use rust_service_template::core::authorization::{CheckError, DELETE_TUPLES_KIND, Permission, Relation, Resource};
use rust_service_template::todo::domain::{Todo, TodoFilter, TodoForCreate, TodoForUpdate};
use rust_service_template::todo::service::TodoError;
use uuid::Uuid;

use crate::support::{Test, TestContext, tests, user};
use crate::todo_list_repository::page;
use crate::todo_list_service::{create_list, grant};

pub fn tests() -> Vec<Test> {
    tests![
        create_and_get_in_own_list,
        create_rejects_an_empty_name,
        create_in_an_unreadable_list_is_list_not_found,
        create_in_a_read_only_list_is_forbidden,
        create_in_a_deleted_list_is_list_not_found,
        get_through_another_list_is_not_found,
        update_completes_and_reopens,
        delete_removes_the_todo_and_its_tuple,
        list_all_covers_shared_lists_and_filters,
        list_by_unreadable_list_is_list_not_found,
    ]
}

async fn create_todo(cx: &TestContext, user_id: &str, list_id: Uuid, name: &str) -> Todo {
    cx.todos()
        .create(user_id, list_id, TodoForCreate { name: name.to_owned() }, None)
        .await
        .expect("create todo")
        .created()
        .expect("created")
}

async fn create_and_get_in_own_list(cx: TestContext) {
    let owner = user();
    let list = create_list(&cx, &owner, "Home").await;
    let todo = create_todo(&cx, &owner, list.id, "Dishes").await;
    assert_eq!(
        (todo.name.as_str(), todo.todo_list_id, todo.completed_at),
        ("Dishes", list.id, None)
    );
    assert_eq!(cx.todos().get(&owner, list.id, todo.id).await.expect("get"), todo);
}

async fn create_rejects_an_empty_name(cx: TestContext) {
    let owner = user();
    let list = create_list(&cx, &owner, "Home").await;
    let result = cx
        .todos()
        .create(&owner, list.id, TodoForCreate { name: String::new() }, None)
        .await;
    assert!(matches!(result, Err(TodoError::Invalid(_))), "{result:?}");
}

async fn create_in_an_unreadable_list_is_list_not_found(cx: TestContext) {
    let list = create_list(&cx, &user(), "Private").await;
    let result = cx
        .todos()
        .create(
            &user(),
            list.id,
            TodoForCreate {
                name: "Sneaky".to_owned(),
            },
            None,
        )
        .await;
    assert!(
        matches!(result, Err(TodoError::ListNotFound(id)) if id == list.id),
        "{result:?}"
    );
}

async fn create_in_a_deleted_list_is_list_not_found(cx: TestContext) {
    let owner = user();
    let list = create_list(&cx, &owner, "Gone").await;
    cx.todo_lists().delete(&owner, list.id, None).await.expect("delete");
    // The list's tuples stay until the job runs, so the check passes and the insert finds no list.
    let result = cx
        .todos()
        .create(
            &owner,
            list.id,
            TodoForCreate {
                name: "Late".to_owned(),
            },
            None,
        )
        .await;
    assert!(
        matches!(result, Err(TodoError::ListNotFound(id)) if id == list.id),
        "{result:?}"
    );
}

async fn create_in_a_read_only_list_is_forbidden(cx: TestContext) {
    let viewer = user();
    let list = create_list(&cx, &user(), "Shared").await;
    grant(&cx, &viewer, Relation::Viewer, list.id).await;
    let result = cx
        .todos()
        .create(
            &viewer,
            list.id,
            TodoForCreate {
                name: "Nope".to_owned(),
            },
            None,
        )
        .await;
    assert!(
        matches!(&result, Err(TodoError::Forbidden(f)) if f.permission == Permission::CanWrite),
        "{result:?}"
    );
}

/// The permission check passes (the user can read both lists), so the repository's id + list id match is what
/// stops reaching a todo through the wrong list.
async fn get_through_another_list_is_not_found(cx: TestContext) {
    let owner = user();
    let home = create_list(&cx, &owner, "Home").await;
    let work = create_list(&cx, &owner, "Work").await;
    let todo = create_todo(&cx, &owner, home.id, "Dishes").await;

    let result = cx.todos().get(&owner, work.id, todo.id).await;
    assert!(
        matches!(result, Err(TodoError::NotFound(id)) if id == todo.id),
        "{result:?}"
    );
    let update = TodoForUpdate {
        id: todo.id,
        name: "Moved?".to_owned(),
        completed: true,
    };
    let result = cx.todos().update(&owner, work.id, update, None).await;
    assert!(matches!(result, Err(TodoError::NotFound(_))), "{result:?}");
    let result = cx.todos().delete(&owner, work.id, todo.id, None).await;
    assert!(matches!(result, Err(TodoError::NotFound(_))), "{result:?}");
}

async fn update_completes_and_reopens(cx: TestContext) {
    let owner = user();
    let list = create_list(&cx, &owner, "Home").await;
    let todo = create_todo(&cx, &owner, list.id, "Dishes").await;

    let complete = TodoForUpdate {
        id: todo.id,
        name: "Dishes".to_owned(),
        completed: true,
    };
    let completed = cx
        .todos()
        .update(&owner, list.id, complete.clone(), None)
        .await
        .expect("complete");
    let completed_at = completed.completed_at.expect("completed");
    let again = cx
        .todos()
        .update(&owner, list.id, complete, None)
        .await
        .expect("complete again");
    assert_eq!(
        again.completed_at,
        Some(completed_at),
        "completing again keeps the time"
    );

    let reopen = TodoForUpdate {
        id: todo.id,
        name: "Dishes, properly".to_owned(),
        completed: false,
    };
    let reopened = cx.todos().update(&owner, list.id, reopen, None).await.expect("reopen");
    assert_eq!(
        (reopened.name.as_str(), reopened.completed_at),
        ("Dishes, properly", None)
    );
}

async fn delete_removes_the_todo_and_its_tuple(cx: TestContext) {
    let owner = user();
    let list = create_list(&cx, &owner, "Home").await;
    let todo = create_todo(&cx, &owner, list.id, "Dishes").await;

    cx.todos().delete(&owner, list.id, todo.id, None).await.expect("delete");
    assert_eq!(cx.job_count(DELETE_TUPLES_KIND).await, 1);
    cx.run_due_jobs().await;
    assert_eq!(cx.job_count(DELETE_TUPLES_KIND).await, 0);
    let resource = Resource::Todo {
        id: todo.id,
        list_id: list.id,
    };
    let check = cx.authorization.check(&owner, Permission::CanRead, resource).await;
    assert!(
        matches!(check, Err(CheckError::NotFound)),
        "parent_list tuple deleted: {check:?}"
    );
    let result = cx.todos().delete(&owner, list.id, todo.id, None).await;
    assert!(matches!(result, Err(TodoError::NotFound(_))), "{result:?}");
    assert_eq!(
        cx.job_count(DELETE_TUPLES_KIND).await,
        0,
        "a failed delete enqueues nothing"
    );
}

async fn list_all_covers_shared_lists_and_filters(cx: TestContext) {
    let (alice, bob) = (user(), user());
    let own = create_list(&cx, &alice, "Alice's").await;
    let shared = create_list(&cx, &bob, "Bob's, shared").await;
    let private = create_list(&cx, &bob, "Bob's, private").await;
    grant(&cx, &alice, Relation::Viewer, shared.id).await;
    create_todo(&cx, &alice, own.id, "own open").await;
    let done = create_todo(&cx, &bob, shared.id, "shared done").await;
    cx.todos()
        .update(
            &bob,
            shared.id,
            TodoForUpdate {
                id: done.id,
                name: done.name.clone(),
                completed: true,
            },
            None,
        )
        .await
        .expect("complete");
    create_todo(&cx, &bob, private.id, "private").await;

    let names = |todos: &[Todo]| todos.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
    let all = cx
        .todos()
        .list_all(&alice, TodoFilter::default(), page(1, 20))
        .await
        .expect("all");
    assert_eq!(names(&all.data), ["own open", "shared done"]);
    let completed = cx
        .todos()
        .list_all(&alice, TodoFilter { completed: Some(true) }, page(1, 20))
        .await
        .expect("done");
    assert_eq!(names(&completed.data), ["shared done"]);
    let in_shared = cx
        .todos()
        .list_by_list(&alice, shared.id, TodoFilter::default(), page(1, 20))
        .await
        .expect("one");
    assert_eq!(names(&in_shared.data), ["shared done"]);
}

async fn list_by_unreadable_list_is_list_not_found(cx: TestContext) {
    let list = create_list(&cx, &user(), "Private").await;
    let result = cx
        .todos()
        .list_by_list(&user(), list.id, TodoFilter::default(), page(1, 20))
        .await;
    assert!(
        matches!(result, Err(TodoError::ListNotFound(id)) if id == list.id),
        "{result:?}"
    );
}
