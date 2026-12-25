//! Paging query parameters.

use std::num::{NonZeroU32, NonZeroU64};

use todo_api::types::PaginationMetadata;

use crate::core::page::{Page, PageRequest};
use crate::core::validation::Code;
use crate::http::problem::{ErrorItem, Problem, Source};

/// The page size when `pageSize` is absent.
pub const DEFAULT_PAGE_SIZE: u32 = 20;
/// The largest `pageSize` the spec allows.
pub const MAX_PAGE_SIZE: u32 = 100;

/// Applies defaults to the optional `pageSize` and `page` parameters and enforces the spec's bounds. The
/// generated router already rejects out-of-range values; this keeps the service safe on its own.
///
/// # Errors
///
/// A contract-violation 400 naming each parameter that is out of range.
pub fn page_request(page_size: Option<i64>, page: Option<i64>) -> Result<PageRequest, Problem> {
    let page_size = page_size.unwrap_or(i64::from(DEFAULT_PAGE_SIZE));
    let page = page.unwrap_or(1);
    let mut errors = Vec::new();
    if page_size < 1 {
        errors.push(parameter_error("pageSize", Code::ValueTooSmall));
    } else if page_size > i64::from(MAX_PAGE_SIZE) {
        errors.push(parameter_error("pageSize", Code::ValueTooLarge));
    }
    if page < 1 {
        errors.push(parameter_error("page", Code::ValueTooSmall));
    }
    match (
        u32::try_from(page_size).ok().and_then(NonZeroU32::new),
        u64::try_from(page).ok().and_then(NonZeroU64::new),
    ) {
        (Some(page_size), Some(page)) if errors.is_empty() => Ok(PageRequest { page, page_size }),
        _ => Err(Problem::contract_violation(errors)),
    }
}

fn parameter_error(name: &str, code: Code) -> ErrorItem {
    ErrorItem::contract(Source::Parameter(name.to_owned()), code)
}

/// A page's metadata, for the response.
#[must_use]
pub fn pagination<T>(page: &Page<T>) -> PaginationMetadata {
    PaginationMetadata {
        page: i64::try_from(page.request.page.get()).unwrap_or(i64::MAX),
        page_size: i64::from(page.request.page_size.get()),
        total_pages: i64::try_from(page.total_pages()).unwrap_or(i64::MAX),
        total_rows: i64::try_from(page.total_rows).unwrap_or(i64::MAX),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_apply() {
        let request = page_request(None, None).expect("defaults");
        assert_eq!((request.page.get(), request.page_size.get()), (1, DEFAULT_PAGE_SIZE));
    }

    #[test]
    fn bounds_are_enforced() {
        for (size, page) in [
            (Some(0), None),
            (Some(101), None),
            (Some(-1), None),
            (None, Some(0)),
            (None, Some(-5)),
        ] {
            assert!(page_request(size, page).is_err(), "{size:?} {page:?}");
        }
        let both = page_request(Some(0), Some(0)).expect_err("both out of range");
        assert_eq!(
            both.errors.expect("items"),
            [
                parameter_error("pageSize", Code::ValueTooSmall),
                parameter_error("page", Code::ValueTooSmall)
            ]
        );
        assert!(page_request(Some(100), Some(3)).is_ok());
    }
}
