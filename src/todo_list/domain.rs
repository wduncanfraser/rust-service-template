//! Todo-list domain types.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::core::validation::{ValidationErrors, Validator, item_name, min_length};

/// A stored todo list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoList {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub created_by_user_id: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub version: i64,
}

/// What the repository writes for a todo list. The database sets the timestamps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoListForSave {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub created_by_user_id: String,
}

impl TodoList {
    /// The fields the repository writes, to change and save again.
    #[must_use]
    pub fn into_save(self) -> TodoListForSave {
        TodoListForSave {
            id: self.id,
            name: self.name,
            description: self.description,
            created_by_user_id: self.created_by_user_id,
        }
    }
}

impl TodoListForSave {
    /// Sets the fields an update changes.
    #[must_use]
    pub fn apply(self, update: TodoListForUpdate) -> Self {
        Self {
            name: update.name,
            description: update.description,
            ..self
        }
    }
}

/// The input for creating a todo list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoListForCreate {
    pub name: String,
    pub description: Option<String>,
}

impl TodoListForCreate {
    /// Checks the input.
    ///
    /// # Errors
    ///
    /// Returns every rule the input breaks.
    pub fn validate(&self) -> Result<(), ValidationErrors> {
        validate(&self.name, self.description.as_deref())
    }

    /// The new list to save, with a fresh id.
    #[must_use]
    pub fn into_save(self, created_by_user_id: &str) -> TodoListForSave {
        TodoListForSave {
            id: Uuid::new_v4(),
            name: self.name,
            description: self.description,
            created_by_user_id: created_by_user_id.to_owned(),
        }
    }
}

/// The input for updating a todo list. A `None` description clears it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoListForUpdate {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
}

impl TodoListForUpdate {
    /// Checks the input.
    ///
    /// # Errors
    ///
    /// Returns every rule the input breaks.
    pub fn validate(&self) -> Result<(), ValidationErrors> {
        validate(&self.name, self.description.as_deref())
    }
}

fn validate(name: &str, description: Option<&str>) -> Result<(), ValidationErrors> {
    let mut v = Validator::new();
    v.field("name", name, &item_name());
    v.optional_field("description", description, &[min_length(1)]);
    v.finish()
}
