//! `todo` repository against a real database.

use chrono::Utc;
use rust_service_template::core::repository::RepositoryError;
use rust_service_template::todo::domain::{Todo, TodoFilter, TodoForSave};
use rust_service_template::todo::repository;
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{Test, TestContext, tests};
use crate::todo_list_repository::{insert_list, page};

pub fn tests() -> Vec<Test> {
    tests![
        insert_then_update_sets_completion,
        insert_into_unknown_list_violates_a_constraint,
        get_through_another_list_is_not_found,
        delete_through_another_list_is_not_found,
        list_in_lists_filters_and_pages,
    ]
}

fn new_todo(list_id: Uuid, name: &str, completed: bool) -> TodoForSave {
    TodoForSave {
        id: Uuid::new_v4(),
        name: name.to_owned(),
        completed_at: completed.then(Utc::now),
        todo_list_id: list_id,
        created_by_user_id: "user-1".to_owned(),
    }
}

async fn insert(pool: &PgPool, todo: &TodoForSave) -> Todo {
    let mut conn = pool.acquire().await.expect("connection");
    repository::insert(&mut conn, todo).await.expect("insert todo")
}

async fn insert_then_update_sets_completion(cx: TestContext) {
    let list = insert_list(&cx.pool, "Chores").await;
    let new = new_todo(list.id, "Sweep", false);
    let inserted = insert(&cx.pool, &new).await;
    assert_eq!(
        (inserted.name.as_str(), inserted.completed_at, inserted.todo_list_id),
        ("Sweep", None, list.id)
    );

    let completed_at = Utc::now();
    let change = TodoForSave {
        name: "Sweep the porch".to_owned(),
        completed_at: Some(completed_at),
        ..new
    };
    let mut conn = cx.pool.acquire().await.expect("connection");
    let updated = repository::update(&mut conn, &change, inserted.version)
        .await
        .expect("update");
    assert_eq!((updated.name.as_str(), updated.version), ("Sweep the porch", 2));
    // Postgres stores microseconds.
    let stored = updated.completed_at.expect("completed");
    assert!(
        (stored - completed_at)
            .num_microseconds()
            .is_some_and(|us| us.abs() <= 1),
        "{stored} vs {completed_at}"
    );
    assert_eq!(updated.created_at, inserted.created_at);
}

async fn insert_into_unknown_list_violates_a_constraint(cx: TestContext) {
    let mut conn = cx.pool.acquire().await.expect("connection");
    let error = repository::insert(&mut conn, &new_todo(Uuid::new_v4(), "Orphan", false))
        .await
        .expect_err("no such list");
    assert!(matches!(error, RepositoryError::ConstraintViolation(_)), "{error:?}");
}

async fn get_through_another_list_is_not_found(cx: TestContext) {
    let home = insert_list(&cx.pool, "Home").await;
    let work = insert_list(&cx.pool, "Work").await;
    let todo = insert(&cx.pool, &new_todo(home.id, "Dishes", false)).await;
    let mut conn = cx.pool.acquire().await.expect("connection");

    assert_eq!(
        repository::get(&mut conn, home.id, todo.id).await.expect("own list"),
        todo
    );
    assert!(matches!(
        repository::get(&mut conn, work.id, todo.id).await,
        Err(RepositoryError::NotFound)
    ));
}

async fn delete_through_another_list_is_not_found(cx: TestContext) {
    let home = insert_list(&cx.pool, "Home").await;
    let work = insert_list(&cx.pool, "Work").await;
    let todo = insert(&cx.pool, &new_todo(home.id, "Dishes", false)).await;
    let mut conn = cx.pool.acquire().await.expect("connection");

    assert!(matches!(
        repository::delete(&mut conn, work.id, todo.id, None).await,
        Err(RepositoryError::NotFound)
    ));
    assert_eq!(
        repository::get(&mut conn, home.id, todo.id).await.expect("still there"),
        todo
    );
    repository::delete(&mut conn, home.id, todo.id, None)
        .await
        .expect("delete");
    assert!(matches!(
        repository::get(&mut conn, home.id, todo.id).await,
        Err(RepositoryError::NotFound)
    ));
}

async fn list_in_lists_filters_and_pages(cx: TestContext) {
    let home = insert_list(&cx.pool, "Home").await;
    let work = insert_list(&cx.pool, "Work").await;
    let other = insert_list(&cx.pool, "Not requested").await;
    insert(&cx.pool, &new_todo(home.id, "home open", false)).await;
    insert(&cx.pool, &new_todo(work.id, "work done", true)).await;
    insert(&cx.pool, &new_todo(home.id, "home done", true)).await;
    insert(&cx.pool, &new_todo(other.id, "other open", false)).await;
    let lists = [home.id, work.id];
    let mut conn = cx.pool.acquire().await.expect("connection");

    let names = |todos: &[Todo]| todos.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
    let all = repository::list_in_lists(&mut conn, &lists, TodoFilter::default(), page(1, 20))
        .await
        .expect("all");
    assert_eq!(names(&all.data), ["home open", "work done", "home done"]);
    assert_eq!(all.total_rows, 3);

    let done = repository::list_in_lists(&mut conn, &lists, TodoFilter { completed: Some(true) }, page(1, 20))
        .await
        .expect("completed");
    assert_eq!(names(&done.data), ["work done", "home done"]);

    let open = repository::list_in_lists(&mut conn, &lists, TodoFilter { completed: Some(false) }, page(1, 20))
        .await
        .expect("open");
    assert_eq!(names(&open.data), ["home open"]);

    let second_page = repository::list_in_lists(&mut conn, &lists, TodoFilter::default(), page(2, 2))
        .await
        .expect("page 2");
    assert_eq!(names(&second_page.data), ["home done"]);
    assert_eq!((second_page.total_rows, second_page.total_pages()), (3, 2));

    let none = repository::list_in_lists(&mut conn, &[], TodoFilter::default(), page(1, 20))
        .await
        .expect("none");
    assert_eq!(none.data, vec![]);
}
