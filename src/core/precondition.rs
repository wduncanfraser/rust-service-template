//! Conditional changes: what a change requires of a resource's version.

/// What a conditional change requires of a resource's version, checked against the version read under lock before
/// anything is written. No precondition (`None`) means the change applies whatever the version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionPrecondition {
    /// Any version, so only that the resource exists.
    Any,
    /// One of these versions. Empty when nothing the client sent can match, so it's never met.
    OneOf(Vec<i64>),
}

impl VersionPrecondition {
    /// Whether a resource at `version` meets this precondition.
    #[must_use]
    pub fn is_met_by(&self, version: i64) -> bool {
        match self {
            Self::Any => true,
            Self::OneOf(versions) => versions.contains(&version),
        }
    }
}

/// A resource's version doesn't meet a change's precondition, so nothing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("version precondition failed")]
pub struct PreconditionFailed;

/// Checks a resource's `version` against a change's precondition.
///
/// # Errors
///
/// [`PreconditionFailed`] if `version` doesn't meet `precondition`. No precondition is met by any version.
pub fn check(precondition: Option<&VersionPrecondition>, version: i64) -> Result<(), PreconditionFailed> {
    if precondition.is_none_or(|p| p.is_met_by(version)) {
        Ok(())
    } else {
        Err(PreconditionFailed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_precondition_is_met_by_any_version() {
        assert_eq!(check(None, 3), Ok(()));
    }

    #[test]
    fn any_is_met_by_any_version() {
        assert_eq!(check(Some(&VersionPrecondition::Any), 3), Ok(()));
    }

    #[test]
    fn one_of_is_met_only_by_its_versions() {
        let precondition = VersionPrecondition::OneOf(vec![1, 3]);
        assert_eq!(check(Some(&precondition), 3), Ok(()));
        assert_eq!(check(Some(&precondition), 2), Err(PreconditionFailed));
        assert_eq!(
            check(Some(&VersionPrecondition::OneOf(vec![])), 1),
            Err(PreconditionFailed)
        );
    }
}
