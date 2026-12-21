//! Todo-list domain types.

use chrono::{DateTime, Utc};
use uuid::Uuid;

/// A stored todo list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoList {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub created_by_user_id: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// What the repository writes for a todo list. The database sets the timestamps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoListForSave {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub created_by_user_id: String,
}

impl From<TodoList> for TodoListForSave {
    fn from(list: TodoList) -> Self {
        Self {
            id: list.id,
            name: list.name,
            description: list.description,
            created_by_user_id: list.created_by_user_id,
        }
    }
}
