//! Placeholder implementation of the generated API traits: every operation answers
//! 501 Not Implemented with a Problem Details body. Replaced by the feature modules.

use axum::http::StatusCode;
use todo_api::server::api::{TodoListsApi, TodosApi};
use todo_api::server::errors::{
    CreateTodoInListResponse, CreateTodoListResponse, DeleteTodoInListResponse, DeleteTodoListResponse,
    GetTodoInListResponse, GetTodoListResponse, ListTodoListsServerResponse, ListTodosInListServerResponse,
    ListTodosServerResponse, UpdateTodoInListResponse, UpdateTodoListResponse,
};
use todo_api::types::{ApiProblem, CreateTodoListRequest, CreateTodoRequest, UpdateTodoListRequest, UpdateTodoRequest};

/// Answers every operation with 501 Not Implemented.
#[derive(Clone, Copy, Debug, Default)]
pub struct NotImplemented;

fn not_implemented() -> (StatusCode, ApiProblem) {
    let status = StatusCode::NOT_IMPLEMENTED;
    let problem = ApiProblem {
        r#type: "about:blank".to_owned(),
        title: "Not Implemented".to_owned(),
        status: i64::from(status.as_u16()),
        detail: "This operation isn't implemented yet.".to_owned(),
        instance: "about:blank".to_owned(),
        errors: None,
    };
    (status, problem)
}

#[async_trait::async_trait]
impl TodoListsApi for NotImplemented {
    async fn list_todo_lists(&self, _page_size: Option<i64>, _page: Option<i64>) -> ListTodoListsServerResponse {
        let (status, problem) = not_implemented();
        ListTodoListsServerResponse::Default(status, problem)
    }

    async fn create_todo_list(&self, _body: CreateTodoListRequest) -> CreateTodoListResponse {
        let (status, problem) = not_implemented();
        CreateTodoListResponse::Default(status, problem)
    }

    async fn get_todo_list(&self, _list_id: String) -> GetTodoListResponse {
        let (status, problem) = not_implemented();
        GetTodoListResponse::Default(status, problem)
    }

    async fn update_todo_list(&self, _list_id: String, _body: UpdateTodoListRequest) -> UpdateTodoListResponse {
        let (status, problem) = not_implemented();
        UpdateTodoListResponse::Default(status, problem)
    }

    async fn delete_todo_list(&self, _list_id: String) -> DeleteTodoListResponse {
        let (status, problem) = not_implemented();
        DeleteTodoListResponse::Default(status, problem)
    }

    async fn list_todos_in_list(
        &self,
        _list_id: String,
        _page_size: Option<i64>,
        _page: Option<i64>,
        _completed: Option<bool>,
    ) -> ListTodosInListServerResponse {
        let (status, problem) = not_implemented();
        ListTodosInListServerResponse::Default(status, problem)
    }

    async fn create_todo_in_list(&self, _list_id: String, _body: CreateTodoRequest) -> CreateTodoInListResponse {
        let (status, problem) = not_implemented();
        CreateTodoInListResponse::Default(status, problem)
    }

    async fn get_todo_in_list(&self, _list_id: String, _todo_id: String) -> GetTodoInListResponse {
        let (status, problem) = not_implemented();
        GetTodoInListResponse::Default(status, problem)
    }

    async fn update_todo_in_list(
        &self,
        _list_id: String,
        _todo_id: String,
        _body: UpdateTodoRequest,
    ) -> UpdateTodoInListResponse {
        let (status, problem) = not_implemented();
        UpdateTodoInListResponse::Default(status, problem)
    }

    async fn delete_todo_in_list(&self, _list_id: String, _todo_id: String) -> DeleteTodoInListResponse {
        let (status, problem) = not_implemented();
        DeleteTodoInListResponse::Default(status, problem)
    }
}

#[async_trait::async_trait]
impl TodosApi for NotImplemented {
    async fn list_todos(
        &self,
        _page_size: Option<i64>,
        _page: Option<i64>,
        _completed: Option<bool>,
    ) -> ListTodosServerResponse {
        let (status, problem) = not_implemented();
        ListTodosServerResponse::Default(status, problem)
    }
}
