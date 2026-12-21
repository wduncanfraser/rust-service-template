//! A small field validator for service input.
//!
//! Rules are plain functions, so shared rules ([`item_name`]) and module-specific ones compose the same way:
//!
//! ```
//! use rust_service_template::core::validation::{Validator, item_name, min_length};
//!
//! let name = "";
//! let description = Some("");
//! let mut v = Validator::new();
//! v.field("name", name, &item_name());
//! v.optional_field("description", description, &[min_length(1)]);
//! let errors = v.finish().expect_err("both fields fail");
//! assert_eq!(errors.len(), 2);
//! ```

use std::collections::BTreeMap;
use std::fmt;

/// The longest list or todo name, in characters.
pub const ITEM_NAME_MAX_LENGTH: usize = 255;

/// A check on a value: `None` if it passes, or the failure message.
pub type Rule<T> = Box<dyn Fn(&T) -> Option<String> + Send + Sync>;

/// One failed rule on one field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    pub path: String,
    pub message: String,
}

/// The failed rules of one validation. Never empty.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub struct ValidationErrors(Vec<FieldError>);

impl ValidationErrors {
    /// The failures, in the order the rules ran.
    #[must_use]
    pub fn errors(&self) -> &[FieldError] {
        &self.0
    }

    /// How many rules failed.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Always false: a validation that found nothing returns `Ok`.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Messages grouped by field path: the shape of a Problem Details `errors` member.
    #[must_use]
    pub fn by_field(&self) -> BTreeMap<&str, Vec<&str>> {
        let mut fields: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for error in &self.0 {
            fields.entry(&error.path).or_default().push(&error.message);
        }
        fields
    }
}

impl fmt::Display for ValidationErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("validation failed: ")?;
        for (i, error) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str("; ")?;
            }
            write!(f, "{}: {}", error.path, error.message)?;
        }
        Ok(())
    }
}

/// Collects field failures.
#[derive(Debug, Default)]
pub struct Validator {
    errors: Vec<FieldError>,
}

impl Validator {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies `rules` to a value.
    pub fn field<T: ?Sized>(&mut self, path: &str, value: &T, rules: &[Rule<T>]) -> &mut Self {
        for rule in rules {
            if let Some(message) = rule(value) {
                self.errors.push(FieldError {
                    path: path.to_owned(),
                    message,
                });
            }
        }
        self
    }

    /// Applies `rules` to a value only when it's present.
    pub fn optional_field<T: ?Sized>(&mut self, path: &str, value: Option<&T>, rules: &[Rule<T>]) -> &mut Self {
        if let Some(value) = value {
            self.field(path, value, rules);
        }
        self
    }

    /// The collected failures, if any.
    ///
    /// # Errors
    ///
    /// Returns every failure when at least one rule failed.
    pub fn finish(self) -> Result<(), ValidationErrors> {
        if self.errors.is_empty() {
            Ok(())
        } else {
            Err(ValidationErrors(self.errors))
        }
    }
}

/// At least `n` characters (not bytes).
pub fn min_length(n: usize) -> Rule<str> {
    Box::new(move |s: &str| (s.chars().count() < n).then(|| format!("must have at least {n} characters")))
}

/// At most `n` characters (not bytes).
pub fn max_length(n: usize) -> Rule<str> {
    Box::new(move |s: &str| (s.chars().count() > n).then(|| format!("must have at most {n} characters")))
}

/// The shared rules for list and todo names: 1 to [`ITEM_NAME_MAX_LENGTH`] characters.
pub fn item_name() -> [Rule<str>; 2] {
    [min_length(1), max_length(ITEM_NAME_MAX_LENGTH)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn validate_name(name: &str) -> Result<(), ValidationErrors> {
        let mut v = Validator::new();
        v.field("name", name, &item_name());
        v.finish()
    }

    #[test]
    fn item_name_accepts_one_to_255_characters() {
        assert_eq!(validate_name("a"), Ok(()));
        assert_eq!(validate_name(&"a".repeat(ITEM_NAME_MAX_LENGTH)), Ok(()));
    }

    #[test]
    fn item_name_counts_characters_not_bytes() {
        assert_eq!(validate_name(&"é".repeat(ITEM_NAME_MAX_LENGTH)), Ok(()));
    }

    #[test]
    fn item_name_rejects_empty_and_too_long() {
        let empty = validate_name("").expect_err("empty");
        assert_eq!(
            empty.by_field(),
            BTreeMap::from([("name", vec!["must have at least 1 characters"])])
        );
        let long = validate_name(&"a".repeat(ITEM_NAME_MAX_LENGTH + 1)).expect_err("too long");
        assert_eq!(
            long.to_string(),
            "validation failed: name: must have at most 255 characters"
        );
    }

    #[test]
    fn optional_fields_are_checked_only_when_present() {
        let mut v = Validator::new();
        v.optional_field("description", None, &[min_length(1)]);
        assert_eq!(v.finish(), Ok(()));
        let mut v = Validator::new();
        v.optional_field("description", Some(""), &[min_length(1)]);
        assert_eq!(v.finish().expect_err("empty").errors()[0].path, "description");
    }
}
