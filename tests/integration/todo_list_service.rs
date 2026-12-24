//! `TodoListService` against Postgres and OpenFGA.

use std::sync::Arc;

use async_trait::async_trait;
use rust_service_template::core::authorization::{
    AuthorizationFailure, AuthorizationService, CheckError, DELETE_TUPLES_KIND, Permission, Relation, Resource,
    ResourceType, Tuple,
};
use rust_service_template::core::idempotency::Outcome;
use rust_service_template::core::service::Unexpected;
use rust_service_template::todo::domain::TodoForCreate;
use rust_service_template::todo_list::domain::{TodoList, TodoListForCreate, TodoListForUpdate};
use rust_service_template::todo_list::repository;
use rust_service_template::todo_list::service::{TodoListError, TodoListService};
use uuid::Uuid;

use crate::support::{Test, TestContext, idempotency, tests, user};
use crate::todo_list_repository::page;

pub fn tests() -> Vec<Test> {
    tests![
        create_makes_the_user_owner,
        create_rejects_invalid_input,
        create_rolls_back_when_the_owner_tuple_fails,
        list_returns_own_and_shared_lists_only,
        get_without_access_is_not_found,
        viewer_can_read_but_not_update,
        editor_can_update_but_not_delete,
        update_renames_and_clears_the_description,
        delete_removes_the_list_and_its_tuples,
        delete_cleans_up_more_todos_than_one_write_allows,
    ]
}

pub async fn create_list(cx: &TestContext, owner: &str, name: &str) -> TodoList {
    let input = TodoListForCreate {
        name: name.to_owned(),
        description: None,
    };
    created(cx.todo_lists().create(owner, input, None).await.expect("create list"))
}

/// The value a create without an idempotency key made.
pub fn created<T>(outcome: Outcome<T>) -> T {
    outcome.created().expect("created, not replayed")
}

pub async fn grant(cx: &TestContext, user_id: &str, relation: Relation, list_id: Uuid) {
    let tuple = Tuple::User {
        user_id: user_id.to_owned(),
        relation,
        resource: Resource::TodoList(list_id),
    };
    cx.authorization.write_tuples(&[tuple]).await.expect("grant");
}

async fn create_makes_the_user_owner(cx: TestContext) {
    let owner = user();
    let input = TodoListForCreate {
        name: "Groceries".to_owned(),
        description: Some("Weekly".to_owned()),
    };
    let list = created(cx.todo_lists().create(&owner, input, None).await.expect("create"));
    assert_eq!(
        (list.name.as_str(), list.description.as_deref()),
        ("Groceries", Some("Weekly"))
    );
    assert_eq!(list.created_by_user_id, owner);

    assert_eq!(cx.todo_lists().get(&owner, list.id).await.expect("get"), list);
    cx.authorization
        .check(&owner, Permission::CanDelete, Resource::TodoList(list.id))
        .await
        .expect("owner");
}

async fn create_rejects_invalid_input(cx: TestContext) {
    let owner = user();
    let input = TodoListForCreate {
        name: String::new(),
        description: Some(String::new()),
    };
    let Err(TodoListError::Invalid(errors)) = cx.todo_lists().create(&owner, input, None).await else {
        panic!("expected Invalid");
    };
    assert_eq!(
        errors.errors().iter().map(|e| e.path.as_str()).collect::<Vec<_>>(),
        ["name", "description"]
    );
    let lists = cx.todo_lists().list(&owner, page(1, 20)).await.expect("list");
    assert_eq!(lists.total_rows, 0);
}

/// Delegates to the real service, except that tuple writes fail.
#[derive(Debug)]
struct FailingWrites(Arc<dyn AuthorizationService>);

#[async_trait]
impl AuthorizationService for FailingWrites {
    async fn check(&self, user_id: &str, permission: Permission, resource: Resource) -> Result<(), CheckError> {
        self.0.check(user_id, permission, resource).await
    }
    async fn list_resource_ids(
        &self,
        user_id: &str,
        permission: Permission,
        resource_type: ResourceType,
    ) -> Result<Vec<Uuid>, AuthorizationFailure> {
        self.0.list_resource_ids(user_id, permission, resource_type).await
    }
    async fn write_tuples(&self, _: &[Tuple]) -> Result<(), AuthorizationFailure> {
        Err(AuthorizationFailure::new("write", "injected failure"))
    }
    async fn delete_tuples(&self, tuples: &[Tuple]) -> Result<(), AuthorizationFailure> {
        self.0.delete_tuples(tuples).await
    }
    async fn delete_all_tuples_for(&self, resource_type: ResourceType, id: Uuid) -> Result<(), AuthorizationFailure> {
        self.0.delete_all_tuples_for(resource_type, id).await
    }
}

async fn create_rolls_back_when_the_owner_tuple_fails(cx: TestContext) {
    let service = TodoListService::new(
        cx.pool.clone(),
        Arc::new(FailingWrites(cx.authorization.clone())),
        idempotency(),
    );
    let input = TodoListForCreate {
        name: "Orphan".to_owned(),
        description: None,
    };
    let error = service
        .create(&user(), input, None)
        .await
        .expect_err("tuple write fails");
    assert!(
        matches!(error, TodoListError::Unexpected(Unexpected::Authorization(_))),
        "{error:?}"
    );

    let rows = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM todo_list")
        .fetch_one(&cx.pool)
        .await
        .expect("count");
    assert_eq!(rows, 0, "the insert was rolled back");
}

async fn list_returns_own_and_shared_lists_only(cx: TestContext) {
    let (alice, bob) = (user(), user());
    let own = create_list(&cx, &alice, "Alice's").await;
    let shared = create_list(&cx, &bob, "Shared by Bob").await;
    create_list(&cx, &bob, "Bob's private").await;
    grant(&cx, &alice, Relation::Viewer, shared.id).await;

    let lists = cx.todo_lists().list(&alice, page(1, 20)).await.expect("list");
    assert_eq!(lists.data.iter().map(|l| l.id).collect::<Vec<_>>(), [own.id, shared.id]);
    assert_eq!(lists.total_rows, 2);
}

async fn get_without_access_is_not_found(cx: TestContext) {
    let list = create_list(&cx, &user(), "Private").await;
    let error = cx.todo_lists().get(&user(), list.id).await.expect_err("no access");
    assert!(
        matches!(error, TodoListError::NotFound(id) if id == list.id),
        "{error:?}"
    );
}

async fn viewer_can_read_but_not_update(cx: TestContext) {
    let viewer = user();
    let list = create_list(&cx, &user(), "Shared").await;
    grant(&cx, &viewer, Relation::Viewer, list.id).await;

    assert_eq!(cx.todo_lists().get(&viewer, list.id).await.expect("read"), list);
    let update = TodoListForUpdate {
        id: list.id,
        name: "Renamed".to_owned(),
        description: None,
    };
    let error = cx
        .todo_lists()
        .update(&viewer, update, None)
        .await
        .expect_err("viewer can't write");
    assert!(
        matches!(&error, TodoListError::Forbidden(f) if f.permission == Permission::CanWrite),
        "{error:?}"
    );
}

async fn editor_can_update_but_not_delete(cx: TestContext) {
    let editor = user();
    let list = create_list(&cx, &user(), "Shared").await;
    grant(&cx, &editor, Relation::Editor, list.id).await;

    let update = TodoListForUpdate {
        id: list.id,
        name: "Renamed".to_owned(),
        description: None,
    };
    assert_eq!(
        cx.todo_lists()
            .update(&editor, update, None)
            .await
            .expect("editor writes")
            .name,
        "Renamed"
    );
    let error = cx
        .todo_lists()
        .delete(&editor, list.id, None)
        .await
        .expect_err("editor can't delete");
    assert!(
        matches!(&error, TodoListError::Forbidden(f) if f.permission == Permission::CanDelete),
        "{error:?}"
    );
}

async fn update_renames_and_clears_the_description(cx: TestContext) {
    let owner = user();
    let input = TodoListForCreate {
        name: "Old".to_owned(),
        description: Some("Notes".to_owned()),
    };
    let list = created(cx.todo_lists().create(&owner, input, None).await.expect("create"));

    let update = TodoListForUpdate {
        id: list.id,
        name: "New".to_owned(),
        description: None,
    };
    let updated = cx.todo_lists().update(&owner, update, None).await.expect("update");
    assert_eq!((updated.name.as_str(), updated.description), ("New", None));
    assert_eq!(
        (updated.created_at, updated.created_by_user_id),
        (list.created_at, owner)
    );
}

async fn delete_removes_the_list_and_its_tuples(cx: TestContext) {
    let (owner, viewer) = (user(), user());
    let list = create_list(&cx, &owner, "Doomed").await;
    grant(&cx, &viewer, Relation::Viewer, list.id).await;
    let todo = cx
        .todos()
        .create(
            &owner,
            list.id,
            TodoForCreate {
                name: "Task".to_owned(),
            },
            None,
        )
        .await
        .expect("todo")
        .created()
        .expect("created");

    cx.todo_lists().delete(&owner, list.id, None).await.expect("delete");

    let mut conn = cx.pool.acquire().await.expect("connection");
    assert!(repository::get(&mut conn, list.id).await.is_err(), "row deleted");
    // The tuples go when the job committed with the delete runs.
    let before = cx
        .authorization
        .check(&viewer, Permission::CanRead, Resource::TodoList(list.id))
        .await;
    assert!(before.is_ok(), "the viewer tuple stays until the job runs: {before:?}");
    assert_eq!(cx.job_count(DELETE_TUPLES_KIND).await, 1);
    cx.run_due_jobs().await;
    assert_eq!(cx.job_count(DELETE_TUPLES_KIND).await, 0);
    for (who, resource) in [
        (&owner, Resource::TodoList(list.id)),
        (&viewer, Resource::TodoList(list.id)),
        (
            &owner,
            Resource::Todo {
                id: todo.id,
                list_id: list.id,
            },
        ),
    ] {
        let result = cx.authorization.check(who, Permission::CanRead, resource).await;
        assert!(matches!(result, Err(CheckError::NotFound)), "{resource:?}: {result:?}");
    }
    let readable = cx
        .authorization
        .list_resource_ids(&viewer, Permission::CanRead, ResourceType::TodoList)
        .await;
    assert_eq!(readable.expect("list"), Vec::<Uuid>::new());
}

/// OpenFGA accepts at most 100 tuples per write, so cleanup has to delete in chunks.
async fn delete_cleans_up_more_todos_than_one_write_allows(cx: TestContext) {
    let owner = user();
    let list = create_list(&cx, &owner, "Big").await;
    for i in 0..150 {
        let input = TodoForCreate {
            name: format!("todo {i}"),
        };
        cx.todos().create(&owner, list.id, input, None).await.expect("todo");
    }
    cx.todo_lists().delete(&owner, list.id, None).await.expect("delete");
    let result = cx.todo_lists().get(&owner, list.id).await;
    assert!(matches!(result, Err(TodoListError::NotFound(_))), "{result:?}");
    cx.run_due_jobs().await;
    assert_eq!(cx.job_count(DELETE_TUPLES_KIND).await, 0, "the cleanup succeeded");
    let readable = cx
        .authorization
        .list_resource_ids(&owner, Permission::CanRead, ResourceType::Todo)
        .await
        .expect("list");
    assert_eq!(readable, Vec::<Uuid>::new(), "every parent_list link deleted");
}
