//! Todo domain types.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::core::validation::{ValidationErrors, Validator, item_name};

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
    pub version: i64,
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

impl Todo {
    /// The fields the repository writes, to change and save again.
    #[must_use]
    pub fn into_save(self) -> TodoForSave {
        TodoForSave {
            id: self.id,
            name: self.name,
            completed_at: self.completed_at,
            todo_list_id: self.todo_list_id,
            created_by_user_id: self.created_by_user_id,
        }
    }
}

impl TodoForSave {
    /// Sets the name and completion. A todo that was already completed keeps its completion time, so
    /// completing it again doesn't move it.
    #[must_use]
    pub fn apply(self, update: TodoForUpdate, now: DateTime<Utc>) -> Self {
        let completed_at = match (update.completed, self.completed_at) {
            (false, _) => None,
            (true, Some(at)) => Some(at),
            (true, None) => Some(now),
        };
        Self {
            name: update.name,
            completed_at,
            ..self
        }
    }
}

/// The input for creating a todo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoForCreate {
    pub name: String,
}

impl TodoForCreate {
    /// Checks the input.
    ///
    /// # Errors
    ///
    /// Returns every rule the input breaks.
    pub fn validate(&self) -> Result<(), ValidationErrors> {
        validate(&self.name)
    }

    /// The new, open todo to save in `list_id`, with a fresh id.
    #[must_use]
    pub fn into_save(self, list_id: Uuid, created_by_user_id: &str) -> TodoForSave {
        TodoForSave {
            id: Uuid::new_v4(),
            name: self.name,
            completed_at: None,
            todo_list_id: list_id,
            created_by_user_id: created_by_user_id.to_owned(),
        }
    }
}

/// The input for updating a todo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoForUpdate {
    pub id: Uuid,
    pub name: String,
    pub completed: bool,
}

impl TodoForUpdate {
    /// Checks the input.
    ///
    /// # Errors
    ///
    /// Returns every rule the input breaks.
    pub fn validate(&self) -> Result<(), ValidationErrors> {
        validate(&self.name)
    }
}

fn validate(name: &str) -> Result<(), ValidationErrors> {
    let mut v = Validator::new();
    v.field("name", name, &item_name());
    v.finish()
}

/// Narrows a todo listing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TodoFilter {
    /// `Some(true)` for completed todos only, `Some(false)` for open ones, `None` for both.
    pub completed: Option<bool>,
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;

    use super::*;

    fn saved(completed_at: Option<DateTime<Utc>>) -> TodoForSave {
        TodoForSave {
            id: Uuid::new_v4(),
            name: "old".to_owned(),
            completed_at,
            todo_list_id: Uuid::new_v4(),
            created_by_user_id: "user-1".to_owned(),
        }
    }

    fn update(todo: &TodoForSave, completed: bool) -> TodoForUpdate {
        TodoForUpdate {
            id: todo.id,
            name: "new".to_owned(),
            completed,
        }
    }

    #[test]
    fn completing_an_open_todo_stamps_now() {
        let now = Utc::now();
        let todo = saved(None);
        let updated = todo.clone().apply(update(&todo, true), now);
        assert_eq!((updated.name.as_str(), updated.completed_at), ("new", Some(now)));
    }

    #[test]
    fn completing_again_keeps_the_first_time() {
        let first = Utc::now() - TimeDelta::hours(1);
        let todo = saved(Some(first));
        assert_eq!(
            todo.clone().apply(update(&todo, true), Utc::now()).completed_at,
            Some(first)
        );
    }

    #[test]
    fn reopening_clears_the_time() {
        let todo = saved(Some(Utc::now()));
        assert_eq!(todo.clone().apply(update(&todo, false), Utc::now()).completed_at, None);
    }
}
