//! The todo operations: `TodosApi` (`/todos`), and the operations on a list's todos, which the todo-list
//! module's `TodoListsApi` implementation calls (the generated traits follow the spec's tags, and those
//! operations are tagged `todo-lists`).
//!
//! Each maps the contract types to the service's and turns service errors into Problem Details.

use async_trait::async_trait;
use todo_api::types::{CreateTodoRequest, ListTodosInListResponse, ListTodosResponse, TodoResponse, UpdateTodoRequest};
use todo_api::{
    CreateTodoInListResponse, CreateTodoInListResponseCreatedHeaders, DeleteTodoInListResponse, GetTodoInListResponse,
    GetTodoInListResponseOkHeaders, ListTodosInListServerResponse, ListTodosServerResponse, TodosApi,
    UpdateTodoInListResponse, UpdateTodoInListResponseOkHeaders,
};
use uuid::Uuid;

use crate::core::idempotency::Outcome;
use crate::http::etag::{etag, parse_if_match};
use crate::http::handler::{respond, user};
use crate::http::idempotency;
use crate::http::page::{page_request, pagination};
use crate::http::problem::{Problem, parse_id, todo_list_not_found, todo_not_found};
use crate::todo::domain::{Todo, TodoFilter, TodoForCreate, TodoForUpdate};
use crate::todo::service::{TodoError, TodoService};

/// Implements `TodosApi`.
#[derive(Debug, Clone)]
pub struct TodosHandler {
    todos: TodoService,
}

impl TodosHandler {
    #[must_use]
    pub fn new(todos: TodoService) -> Self {
        Self { todos }
    }
}

#[async_trait]
impl TodosApi for TodosHandler {
    async fn list_todos(
        &self,
        page_size: Option<i64>,
        page: Option<i64>,
        completed: Option<bool>,
    ) -> ListTodosServerResponse {
        respond!({
            let user = user()?;
            let request = page_request(page_size, page)?;
            let todos = self
                .todos
                .list_all(&user, TodoFilter { completed }, request)
                .await
                .map_err(problem)?;
            Ok::<_, Problem>(ListTodosServerResponse::Ok(ListTodosResponse {
                pagination: pagination(&todos),
                data: todos.data.into_iter().map(contract).collect(),
            }))
        })
    }
}

/// `GET /todo-lists/{listId}/todos`.
pub async fn list_in_list(
    todos: &TodoService,
    list_id: &str,
    page_size: Option<i64>,
    page: Option<i64>,
    completed: Option<bool>,
) -> ListTodosInListServerResponse {
    respond!({
        let user = user()?;
        let list_id = parse_id(list_id, todo_list_not_found)?;
        let request = page_request(page_size, page)?;
        let todos = todos
            .list_by_list(&user, list_id, TodoFilter { completed }, request)
            .await
            .map_err(problem)?;
        Ok::<_, Problem>(ListTodosInListServerResponse::Ok(ListTodosInListResponse {
            pagination: pagination(&todos),
            data: todos.data.into_iter().map(contract).collect(),
        }))
    })
}

/// `POST /todo-lists/{listId}/todos`.
pub async fn create_in_list(
    todos: &TodoService,
    list_id: &str,
    idempotency_key: Option<String>,
    body: CreateTodoRequest,
) -> CreateTodoInListResponse {
    respond!({
        let user = user()?;
        let list_id = parse_id(list_id, todo_list_not_found)?;
        let idempotent = idempotency_key
            .map(|key| idempotency::request(&user, key, encode))
            .transpose()?;
        let outcome = todos
            .create(&user, list_id, TodoForCreate { name: body.name }, idempotent.as_ref())
            .await
            .map_err(problem)?;
        let body = match outcome {
            Outcome::Created(todo) => contract(todo),
            Outcome::Replayed(response) => idempotency::replayed(&response)?,
        };
        let headers = CreateTodoInListResponseCreatedHeaders {
            e_tag: etag(body.version),
        };
        Ok::<_, Problem>(CreateTodoInListResponse::Created(body, headers))
    })
}

/// `GET /todo-lists/{listId}/todos/{todoId}`.
pub async fn get_in_list(todos: &TodoService, list_id: &str, todo_id: &str) -> GetTodoInListResponse {
    respond!({
        let user = user()?;
        let (list_id, id) = ids(list_id, todo_id)?;
        let todo = todos.get(&user, list_id, id).await.map_err(problem)?;
        let headers = GetTodoInListResponseOkHeaders {
            e_tag: etag(todo.version),
        };
        Ok::<_, Problem>(GetTodoInListResponse::Ok(contract(todo), headers))
    })
}

/// `PUT /todo-lists/{listId}/todos/{todoId}`.
pub async fn update_in_list(
    todos: &TodoService,
    list_id: &str,
    todo_id: &str,
    if_match: Option<&str>,
    body: UpdateTodoRequest,
) -> UpdateTodoInListResponse {
    respond!({
        let user = user()?;
        let (list_id, id) = ids(list_id, todo_id)?;
        let input = TodoForUpdate {
            id,
            name: body.name,
            completed: body.completed,
        };
        let todo = todos
            .update(&user, list_id, input, parse_if_match(if_match).as_ref())
            .await
            .map_err(problem)?;
        let headers = UpdateTodoInListResponseOkHeaders {
            e_tag: etag(todo.version),
        };
        Ok::<_, Problem>(UpdateTodoInListResponse::Ok(contract(todo), headers))
    })
}

/// `DELETE /todo-lists/{listId}/todos/{todoId}`.
pub async fn delete_in_list(
    todos: &TodoService,
    list_id: &str,
    todo_id: &str,
    if_match: Option<&str>,
) -> DeleteTodoInListResponse {
    respond!({
        let user = user()?;
        let (list_id, id) = ids(list_id, todo_id)?;
        todos
            .delete(&user, list_id, id, parse_if_match(if_match).as_ref())
            .await
            .map_err(problem)?;
        Ok::<_, Problem>(DeleteTodoInListResponse::NoContent)
    })
}

fn ids(list_id: &str, todo_id: &str) -> Result<(Uuid, Uuid), Problem> {
    Ok((
        parse_id(list_id, todo_list_not_found)?,
        parse_id(todo_id, todo_not_found)?,
    ))
}

fn problem(error: TodoError) -> Problem {
    match error {
        TodoError::NotFound(id) => Problem::not_found(todo_not_found(&id)),
        TodoError::ListNotFound(id) => Problem::not_found(todo_list_not_found(&id)),
        TodoError::Forbidden(forbidden) => Problem::forbidden(&forbidden),
        TodoError::Invalid(errors) => Problem::validation_failed(&errors),
        TodoError::IdempotencyKeyReused => Problem::idempotency_key_reused(),
        TodoError::PreconditionFailed(_) => Problem::precondition_failed(),
        TodoError::Unexpected(error) => Problem::unexpected(&error),
    }
}

/// The body of a create's 201, as an idempotency key stores it.
fn encode(todo: &Todo) -> serde_json::Result<String> {
    serde_json::to_string(&contract(todo.clone()))
}

fn contract(todo: Todo) -> TodoResponse {
    TodoResponse {
        id: todo.id.to_string(),
        name: todo.name,
        completed: todo.completed_at.is_some(),
        completed_at: todo.completed_at,
        todo_list_id: todo.todo_list_id.to_string(),
        created_by: todo.created_by_user_id,
        created_at: todo.created_at,
        updated_at: todo.updated_at,
        version: todo.version,
    }
}
