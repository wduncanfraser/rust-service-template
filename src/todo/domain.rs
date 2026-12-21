//! Todo domain types.

use chrono::{DateTime, Utc};
use uuid::Uuid;

/// A stored todo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Todo {
    pub id: Uuid,
    pub name: String,
    pub completed_at: Option<DateTime<Utc>>,
    pub todo_list_id: Uuid,
    pub created_by_user_id: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// What the repository writes for a todo. The database sets the creation and update times.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoForSave {
    pub id: Uuid,
    pub name: String,
    pub completed_at: Option<DateTime<Utc>>,
    pub todo_list_id: Uuid,
    pub created_by_user_id: String,
}

impl From<Todo> for TodoForSave {
    fn from(todo: Todo) -> Self {
        Self {
            id: todo.id,
            name: todo.name,
            completed_at: todo.completed_at,
            todo_list_id: todo.todo_list_id,
            created_by_user_id: todo.created_by_user_id,
        }
    }
}

/// Narrows a todo listing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TodoFilter {
    /// `Some(true)` for completed todos only, `Some(false)` for open ones, `None` for both.
    pub completed: Option<bool>,
}
