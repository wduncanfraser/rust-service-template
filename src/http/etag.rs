//! Entity tags (RFC 9110) for versioned resources: a resource's `ETag` is its version in double quotes, always strong.

use crate::core::precondition::VersionPrecondition;

/// The `ETag` of a resource at `version`.
#[must_use]
pub fn etag(version: i64) -> String {
    format!("\"{version}\"")
}

/// The precondition an `If-Match` header states, or `None` without one. `*` is [`VersionPrecondition::Any`].
/// Otherwise it's the versions of the listed tags; comparison is strong, so a weak tag never matches, nor does one
/// that isn't a version this service issued. The header's syntax was already checked against the contract.
#[must_use]
pub fn parse_if_match(header: Option<&str>) -> Option<VersionPrecondition> {
    let header = header?.trim();
    if header == "*" {
        return Some(VersionPrecondition::Any);
    }
    Some(VersionPrecondition::OneOf(
        header
            .split(',')
            .map(str::trim)
            .filter(|tag| !tag.starts_with("W/"))
            // Strong comparison is of the whole tag, so `"01"` isn't version 1's `"1"`.
            .filter_map(|tag| {
                tag.trim_matches('"')
                    .parse()
                    .ok()
                    .filter(|&version| etag(version) == tag)
            })
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_etag_is_the_version_in_double_quotes() {
        assert_eq!(etag(3), "\"3\"");
    }

    #[test]
    fn no_header_is_no_precondition() {
        assert_eq!(parse_if_match(None), None);
    }

    #[test]
    fn star_is_any_version() {
        assert_eq!(parse_if_match(Some("*")), Some(VersionPrecondition::Any));
    }

    #[test]
    fn a_list_of_tags_is_any_of_their_versions_whatever_the_spacing() {
        assert_eq!(
            parse_if_match(Some(r#" "1" ,"3",  "7""#)),
            Some(VersionPrecondition::OneOf(vec![1, 3, 7]))
        );
    }

    #[test]
    fn comparison_is_strong_so_a_weak_tag_never_matches() {
        assert_eq!(
            parse_if_match(Some(r#"W/"3", "4""#)),
            Some(VersionPrecondition::OneOf(vec![4]))
        );
    }

    #[test]
    fn comparison_is_of_the_whole_tag_so_another_spelling_of_the_version_never_matches() {
        assert_eq!(
            parse_if_match(Some(r#""01", "+1", "-0""#)),
            Some(VersionPrecondition::OneOf(vec![]))
        );
    }

    #[test]
    fn a_tag_that_isnt_a_version_never_matches() {
        assert_eq!(
            parse_if_match(Some(r#""abc""#)),
            Some(VersionPrecondition::OneOf(vec![]))
        );
    }
}
