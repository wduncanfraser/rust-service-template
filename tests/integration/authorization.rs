//! The OpenFGA authorization service's own operations, against the shared store.

use rust_service_template::core::authorization::{CheckError, Permission, Relation, Resource, Tuple};
use uuid::Uuid;

use crate::support::{Test, TestContext, tests, user};

pub fn tests() -> Vec<Test> {
    tests! {
        delete_tuples: [deletes_exactly_the_tuples_given, deletes_all_or_nothing],
    }
}

/// A list owned by one user and viewed by another, with one todo linked to it.
struct Shared {
    list: Resource,
    todo: Resource,
    owner: String,
    viewer: String,
}

impl Shared {
    fn viewer_tuple(&self) -> Tuple {
        Tuple::User {
            user_id: self.viewer.clone(),
            relation: Relation::Viewer,
            resource: self.list,
        }
    }

    fn link(&self) -> Tuple {
        Tuple::Resource {
            child: self.todo,
            relation: Relation::ParentList,
            parent: self.list,
        }
    }
}

async fn shared(cx: &TestContext) -> Shared {
    let list_id = Uuid::new_v4();
    let shared = Shared {
        list: Resource::TodoList(list_id),
        todo: Resource::Todo {
            id: Uuid::new_v4(),
            list_id,
        },
        owner: user(),
        viewer: user(),
    };
    let owner = Tuple::User {
        user_id: shared.owner.clone(),
        relation: Relation::Owner,
        resource: shared.list,
    };
    cx.authorization
        .write_tuples(&[owner, shared.viewer_tuple(), shared.link()])
        .await
        .expect("write");
    shared
}

async fn deletes_exactly_the_tuples_given(cx: TestContext) {
    let shared = shared(&cx).await;
    cx.authorization
        .delete_tuples(&[shared.viewer_tuple(), shared.link()])
        .await
        .expect("delete");

    let viewer = cx
        .authorization
        .check(&shared.viewer, Permission::CanRead, shared.list)
        .await;
    assert!(matches!(viewer, Err(CheckError::NotFound)), "{viewer:?}");
    let owner = cx
        .authorization
        .check(&shared.owner, Permission::CanDelete, shared.list)
        .await;
    assert!(owner.is_ok(), "the owner's tuple stays: {owner:?}");
    // The owner reads the todo only through its parent_list link.
    let todo = cx
        .authorization
        .check(&shared.owner, Permission::CanRead, shared.todo)
        .await;
    assert!(matches!(todo, Err(CheckError::NotFound)), "{todo:?}");
}

/// A tuple that doesn't exist fails the whole write, and the others stay.
async fn deletes_all_or_nothing(cx: TestContext) {
    let shared = shared(&cx).await;
    let missing = Tuple::User {
        user_id: user(),
        relation: Relation::Editor,
        resource: shared.list,
    };

    let result = cx.authorization.delete_tuples(&[shared.viewer_tuple(), missing]).await;
    assert!(result.is_err(), "deleting a missing tuple fails");
    let viewer = cx
        .authorization
        .check(&shared.viewer, Permission::CanRead, shared.list)
        .await;
    assert!(viewer.is_ok(), "the viewer's tuple stays: {viewer:?}");
}
