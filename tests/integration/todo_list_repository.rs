//! `todo_list` repository against a real database.

use std::num::{NonZeroU32, NonZeroU64};

use rust_service_template::core::database::begin_read_snapshot;
use rust_service_template::core::page::PageRequest;
use rust_service_template::core::repository::RepositoryError;
use rust_service_template::todo::domain::TodoForSave;
use rust_service_template::todo::repository as todo_repository;
use rust_service_template::todo_list::domain::{TodoList, TodoListForSave};
use rust_service_template::todo_list::repository;
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{Test, TestContext, tests};

pub fn tests() -> Vec<Test> {
    tests![
        insert_then_update_increments_the_version,
        insert_never_overwrites_an_existing_id,
        update_is_guarded_by_the_version_read,
        get_unknown_id_is_not_found,
        delete_removes_the_list_and_its_todos,
        delete_unknown_id_is_not_found,
        list_by_ids_pages_oldest_first,
        list_by_ids_with_no_ids_is_empty,
        read_snapshot_hides_concurrent_writes,
        get_for_update_waits_for_the_lock_holder_to_commit,
        get_for_update_times_out_on_a_locked_row,
        get_for_update_does_not_wait_on_a_todo_being_created,
    ]
}

pub fn page(page: u64, page_size: u32) -> PageRequest {
    PageRequest {
        page: NonZeroU64::new(page).expect("page >= 1"),
        page_size: NonZeroU32::new(page_size).expect("page_size >= 1"),
    }
}

pub async fn insert_list(pool: &PgPool, name: &str) -> TodoList {
    let list = TodoListForSave {
        id: Uuid::new_v4(),
        name: name.to_owned(),
        description: None,
        created_by_user_id: "user-1".to_owned(),
    };
    let mut conn = pool.acquire().await.expect("connection");
    repository::insert(&mut conn, &list).await.expect("insert list")
}

async fn insert_then_update_increments_the_version(cx: TestContext) {
    let mut conn = cx.pool.acquire().await.expect("connection");
    let new = TodoListForSave {
        id: Uuid::new_v4(),
        name: "Shopping".to_owned(),
        description: Some("Weekly".to_owned()),
        created_by_user_id: "user-1".to_owned(),
    };
    let inserted = repository::insert(&mut conn, &new).await.expect("insert");
    assert_eq!(inserted.version, 1);
    assert_eq!(
        (inserted.id, inserted.name.as_str(), inserted.description.as_deref()),
        (new.id, "Shopping", Some("Weekly"))
    );
    assert_eq!(repository::get(&mut conn, new.id).await.expect("get"), inserted);

    let change = TodoListForSave {
        name: "Groceries".to_owned(),
        description: None,
        ..new.clone()
    };
    let updated = repository::update(&mut conn, &change, inserted.version)
        .await
        .expect("update");
    assert_eq!(updated.version, 2);
    assert_eq!(
        (updated.name.as_str(), updated.description.as_deref()),
        ("Groceries", None)
    );
    assert_eq!(updated.created_at, inserted.created_at);
    assert!(updated.updated_at >= inserted.updated_at);
    assert_eq!(updated.created_by_user_id, "user-1");
}

async fn insert_never_overwrites_an_existing_id(cx: TestContext) {
    let list = insert_list(&cx.pool, "First").await;
    let mut conn = cx.pool.acquire().await.expect("connection");
    let again = TodoListForSave {
        name: "Second".to_owned(),
        created_by_user_id: "user-2".to_owned(),
        ..list.clone().into_save()
    };
    let error = repository::insert(&mut conn, &again).await.expect_err("an existing id");
    assert!(matches!(error, RepositoryError::ConstraintViolation(_)), "{error:?}");
    assert_eq!(repository::get(&mut conn, list.id).await.expect("get").name, "First");
}

async fn update_is_guarded_by_the_version_read(cx: TestContext) {
    let list = insert_list(&cx.pool, "First").await;
    let mut conn = cx.pool.acquire().await.expect("connection");
    let change = |name: &str| TodoListForSave {
        name: name.to_owned(),
        ..list.clone().into_save()
    };
    repository::update(&mut conn, &change("Second"), 1)
        .await
        .expect("update");

    let error = repository::update(&mut conn, &change("Third"), 1)
        .await
        .expect_err("a stale version");
    assert!(matches!(error, RepositoryError::NotFound), "{error:?}");
    assert_eq!(repository::get(&mut conn, list.id).await.expect("get").name, "Second");
}

async fn get_unknown_id_is_not_found(cx: TestContext) {
    let mut conn = cx.pool.acquire().await.expect("connection");
    let error = repository::get(&mut conn, Uuid::new_v4())
        .await
        .expect_err("no such list");
    assert!(matches!(error, RepositoryError::NotFound), "{error:?}");
}

async fn delete_removes_the_list_and_its_todos(cx: TestContext) {
    let list = insert_list(&cx.pool, "Chores").await;
    let mut conn = cx.pool.acquire().await.expect("connection");
    let todo = TodoForSave {
        id: Uuid::new_v4(),
        name: "Sweep".to_owned(),
        completed_at: None,
        todo_list_id: list.id,
        created_by_user_id: "user-1".to_owned(),
    };
    todo_repository::insert(&mut conn, &todo).await.expect("insert todo");

    repository::delete(&mut conn, list.id, None).await.expect("delete");
    assert!(matches!(
        repository::get(&mut conn, list.id).await,
        Err(RepositoryError::NotFound)
    ));
    assert!(matches!(
        todo_repository::get(&mut conn, list.id, todo.id).await,
        Err(RepositoryError::NotFound)
    ));
}

async fn delete_unknown_id_is_not_found(cx: TestContext) {
    let mut conn = cx.pool.acquire().await.expect("connection");
    assert!(matches!(
        repository::delete(&mut conn, Uuid::new_v4(), None).await,
        Err(RepositoryError::NotFound)
    ));
}

async fn list_by_ids_pages_oldest_first(cx: TestContext) {
    let first = insert_list(&cx.pool, "first").await;
    let second = insert_list(&cx.pool, "second").await;
    let third = insert_list(&cx.pool, "third").await;
    let unlisted = insert_list(&cx.pool, "not requested").await;
    let ids = [third.id, first.id, second.id];
    let mut conn = cx.pool.acquire().await.expect("connection");

    let page_one = repository::list_by_ids(&mut conn, &ids, page(1, 2))
        .await
        .expect("page 1");
    let names: Vec<_> = page_one.data.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["first", "second"]);
    assert_eq!((page_one.total_rows, page_one.total_pages()), (3, 2));

    let page_two = repository::list_by_ids(&mut conn, &ids, page(2, 2))
        .await
        .expect("page 2");
    assert_eq!(page_two.data.iter().map(|l| l.id).collect::<Vec<_>>(), [third.id]);

    let past_the_end = repository::list_by_ids(&mut conn, &ids, page(3, 2))
        .await
        .expect("page 3");
    assert_eq!(past_the_end.data, vec![]);
    assert_eq!(past_the_end.total_rows, 3);
    assert!(!page_one.data.iter().chain(&page_two.data).any(|l| l.id == unlisted.id));
}

async fn list_by_ids_with_no_ids_is_empty(cx: TestContext) {
    insert_list(&cx.pool, "exists").await;
    let mut conn = cx.pool.acquire().await.expect("connection");
    let empty = repository::list_by_ids(&mut conn, &[], page(1, 20))
        .await
        .expect("list");
    assert_eq!(empty.data, vec![]);
    assert_eq!(empty.total_rows, 0);
}

async fn read_snapshot_hides_concurrent_writes(cx: TestContext) {
    let existing = insert_list(&cx.pool, "existing").await;
    let later_id = Uuid::new_v4();
    let ids = [existing.id, later_id];

    let mut snapshot = begin_read_snapshot(&cx.pool).await.expect("begin");
    let before = repository::list_by_ids(&mut snapshot, &ids, page(1, 20))
        .await
        .expect("list");
    // Committed by another connection between the two listings.
    let mut other = cx.pool.acquire().await.expect("connection");
    let later = TodoListForSave {
        id: later_id,
        name: "later".to_owned(),
        description: None,
        created_by_user_id: "user-1".to_owned(),
    };
    repository::insert(&mut other, &later).await.expect("insert");
    let after = repository::list_by_ids(&mut snapshot, &ids, page(1, 20))
        .await
        .expect("list");
    snapshot.rollback().await.expect("end");

    assert_eq!((before.total_rows, after.total_rows), (1, 1));
    assert_eq!(after.data.len(), 1);
}

async fn get_for_update_waits_for_the_lock_holder_to_commit(cx: TestContext) {
    let list = insert_list(&cx.pool, "before").await;
    let mut holder = cx.pool.begin().await.expect("begin");
    repository::get_for_update(&mut holder, list.id)
        .await
        .expect("first lock");

    let pool = cx.pool.clone();
    let waiter = tokio::spawn(async move {
        let mut tx = pool.begin().await.expect("begin");
        let locked = repository::get_for_update(&mut tx, list.id).await;
        tx.rollback().await.expect("end");
        locked
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(!waiter.is_finished(), "the second lock waits while the first is held");

    let renamed = TodoListForSave {
        id: list.id,
        name: "after".to_owned(),
        description: None,
        created_by_user_id: list.created_by_user_id.clone(),
    };
    repository::update(&mut holder, &renamed, list.version)
        .await
        .expect("update");
    holder.commit().await.expect("commit");

    let locked = waiter.await.expect("waiter").expect("second lock");
    assert_eq!(locked.name, "after", "the waiter reads the committed row");
}

async fn get_for_update_times_out_on_a_locked_row(cx: TestContext) {
    let list = insert_list(&cx.pool, "contended").await;
    let mut holder = cx.pool.begin().await.expect("begin");
    repository::get_for_update(&mut holder, list.id)
        .await
        .expect("first lock");

    let mut waiter = cx.pool.begin().await.expect("begin");
    let error = repository::get_for_update(&mut waiter, list.id)
        .await
        .expect_err("lock held elsewhere");
    assert!(matches!(error, RepositoryError::LockTimeout(_)), "{error:?}");
    holder.rollback().await.expect("release");
}

/// A todo insert's foreign key check takes `FOR KEY SHARE` on its list until it commits; the update lock doesn't wait
/// for it.
async fn get_for_update_does_not_wait_on_a_todo_being_created(cx: TestContext) {
    let list = insert_list(&cx.pool, "creating").await;
    let mut creating = cx.pool.begin().await.expect("begin");
    sqlx::query("SELECT 1 FROM todo_list WHERE id = $1 FOR KEY SHARE")
        .bind(list.id)
        .execute(&mut *creating)
        .await
        .expect("key share");

    let mut updating = cx.pool.begin().await.expect("begin");
    repository::get_for_update(&mut updating, list.id)
        .await
        .expect("not blocked by the key share lock");
    creating.rollback().await.expect("release");
}
