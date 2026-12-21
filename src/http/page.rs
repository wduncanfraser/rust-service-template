//! Paging query parameters.

use std::num::NonZeroU32;

use todo_api::types::PaginationMetadata;

use crate::core::page::{Page, PageRequest};
use crate::http::problem::Problem;

/// The page size when `pageSize` is absent.
pub const DEFAULT_PAGE_SIZE: u32 = 20;
/// The largest `pageSize` the spec allows.
pub const MAX_PAGE_SIZE: u32 = 100;

/// Applies defaults to the optional `pageSize` and `page` parameters and enforces the spec's bounds. The
/// generated router already rejects out-of-range values; this keeps the service safe on its own.
///
/// # Errors
///
/// A 400 if either value is out of range.
pub fn page_request(page_size: Option<i64>, page: Option<i64>) -> Result<PageRequest, Problem> {
    let page_size = page_size.unwrap_or(i64::from(DEFAULT_PAGE_SIZE));
    let page_size = u32::try_from(page_size)
        .ok()
        .filter(|size| *size <= MAX_PAGE_SIZE)
        .and_then(NonZeroU32::new)
        .ok_or_else(|| Problem::bad_request(format!("pageSize must be between 1 and {MAX_PAGE_SIZE}")))?;
    let page = u32::try_from(page.unwrap_or(1))
        .ok()
        .and_then(NonZeroU32::new)
        .ok_or_else(|| Problem::bad_request("page must be at least 1"))?;
    Ok(PageRequest { page, page_size })
}

/// A page's metadata, for the response.
#[must_use]
pub fn pagination<T>(page: &Page<T>) -> PaginationMetadata {
    PaginationMetadata {
        page: i64::from(page.request.page.get()),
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
        assert!(page_request(Some(100), Some(3)).is_ok());
    }
}
