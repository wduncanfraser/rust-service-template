//! `TodoListsApi`: the todo-list operations, and the operations on a list's todos, which pass straight through
//! to the todo module (`crate::todo::api`). The generated traits follow the spec's tags, and both groups are
//! tagged `todo-lists`.
//!
//! Each maps the contract types to the service's and turns service errors into Problem Details.

use async_trait::async_trait;
use todo_api::types::{
    CreateTodoListRequest, CreateTodoRequest, ListTodoListsResponse, TodoListResponse, UpdateTodoListRequest,
    UpdateTodoRequest,
};
use todo_api::{
    CreateTodoInListResponse, CreateTodoListResponse, DeleteTodoInListResponse, DeleteTodoListResponse,
    GetTodoInListResponse, GetTodoListResponse, ListTodoListsServerResponse, ListTodosInListServerResponse,
    TodoListsApi, UpdateTodoInListResponse, UpdateTodoListResponse,
};

use crate::core::idempotency::Outcome;
use crate::http::handler::{respond, user};
use crate::http::idempotency;
use crate::http::page::{page_request, pagination};
use crate::http::problem::{Problem, parse_id, todo_list_not_found};
use crate::todo;
use crate::todo::service::TodoService;
use crate::todo_list::domain::{TodoList, TodoListForCreate, TodoListForUpdate};
use crate::todo_list::service::{TodoListError, TodoListService};

/// Implements `TodoListsApi`.
#[derive(Debug, Clone)]
pub struct TodoListsHandler {
    todo_lists: TodoListService,
    todos: TodoService,
}

impl TodoListsHandler {
    #[must_use]
    pub fn new(todo_lists: TodoListService, todos: TodoService) -> Self {
        Self { todo_lists, todos }
    }
}

#[async_trait]
impl TodoListsApi for TodoListsHandler {
    async fn list_todo_lists(&self, page_size: Option<i64>, page: Option<i64>) -> ListTodoListsServerResponse {
        respond!({
            let user = user()?;
            let request = page_request(page_size, page)?;
            let lists = self.todo_lists.list(&user, request).await.map_err(problem)?;
            Ok::<_, Problem>(ListTodoListsServerResponse::Ok(ListTodoListsResponse {
                pagination: pagination(&lists),
                data: lists.data.into_iter().map(contract).collect(),
            }))
        })
    }

    async fn create_todo_list(
        &self,
        idempotency_key: Option<String>,
        body: CreateTodoListRequest,
    ) -> CreateTodoListResponse {
        respond!({
            let user = user()?;
            let input = TodoListForCreate {
                name: body.name,
                description: body.description.flatten(),
            };
            let idempotent = idempotency_key
                .map(|key| idempotency::request(&user, key, encode))
                .transpose()?;
            let outcome = self
                .todo_lists
                .create(&user, input, idempotent.as_ref())
                .await
                .map_err(problem)?;
            let body = match outcome {
                Outcome::Created(list) => contract(list),
                Outcome::Replayed(response) => idempotency::replayed(&response)?,
            };
            Ok::<_, Problem>(CreateTodoListResponse::Created(body))
        })
    }

    async fn get_todo_list(&self, list_id: String) -> GetTodoListResponse {
        respond!({
            let user = user()?;
            let id = parse_id(&list_id, todo_list_not_found)?;
            let list = self.todo_lists.get(&user, id).await.map_err(problem)?;
            Ok::<_, Problem>(GetTodoListResponse::Ok(contract(list)))
        })
    }

    /// A `null` or absent description clears it.
    async fn update_todo_list(&self, list_id: String, body: UpdateTodoListRequest) -> UpdateTodoListResponse {
        respond!({
            let user = user()?;
            let id = parse_id(&list_id, todo_list_not_found)?;
            let input = TodoListForUpdate {
                id,
                name: body.name,
                description: body.description.flatten(),
            };
            let list = self.todo_lists.update(&user, input).await.map_err(problem)?;
            Ok::<_, Problem>(UpdateTodoListResponse::Ok(contract(list)))
        })
    }

    async fn delete_todo_list(&self, list_id: String) -> DeleteTodoListResponse {
        respond!({
            let user = user()?;
            let id = parse_id(&list_id, todo_list_not_found)?;
            self.todo_lists.delete(&user, id).await.map_err(problem)?;
            Ok::<_, Problem>(DeleteTodoListResponse::NoContent)
        })
    }

    async fn list_todos_in_list(
        &self,
        list_id: String,
        page_size: Option<i64>,
        page: Option<i64>,
        completed: Option<bool>,
    ) -> ListTodosInListServerResponse {
        todo::api::list_in_list(&self.todos, &list_id, page_size, page, completed).await
    }

    async fn create_todo_in_list(
        &self,
        list_id: String,
        idempotency_key: Option<String>,
        body: CreateTodoRequest,
    ) -> CreateTodoInListResponse {
        todo::api::create_in_list(&self.todos, &list_id, idempotency_key, body).await
    }

    async fn get_todo_in_list(&self, list_id: String, todo_id: String) -> GetTodoInListResponse {
        todo::api::get_in_list(&self.todos, &list_id, &todo_id).await
    }

    async fn update_todo_in_list(
        &self,
        list_id: String,
        todo_id: String,
        body: UpdateTodoRequest,
    ) -> UpdateTodoInListResponse {
        todo::api::update_in_list(&self.todos, &list_id, &todo_id, body).await
    }

    async fn delete_todo_in_list(&self, list_id: String, todo_id: String) -> DeleteTodoInListResponse {
        todo::api::delete_in_list(&self.todos, &list_id, &todo_id).await
    }
}

fn problem(error: TodoListError) -> Problem {
    match error {
        TodoListError::NotFound(id) => Problem::not_found(todo_list_not_found(&id)),
        TodoListError::Forbidden(forbidden) => Problem::forbidden(&forbidden),
        TodoListError::Invalid(errors) => Problem::validation_failed(&errors),
        TodoListError::IdempotencyKeyReused => Problem::idempotency_key_reused(),
        TodoListError::Unexpected(error) => Problem::unexpected(&error),
    }
}

/// The body of a create's 201, as an idempotency key stores it.
fn encode(list: &TodoList) -> serde_json::Result<String> {
    serde_json::to_string(&contract(list.clone()))
}

fn contract(list: TodoList) -> TodoListResponse {
    TodoListResponse {
        id: list.id.to_string(),
        name: list.name,
        description: list.description,
        created_by: list.created_by_user_id,
        created_at: list.created_at,
        updated_at: list.updated_at,
    }
}
