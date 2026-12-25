//! Paging: what a caller asks for, and one page of results.

use std::num::{NonZeroU32, NonZeroU64};

/// The page a caller asks for: a 1-based page number and a page size, both at least 1. The page number takes any value
/// the contract allows (an `int64`): a page past the last is empty, however large.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageRequest {
    pub page: NonZeroU64,
    pub page_size: NonZeroU32,
}

impl PageRequest {
    /// Rows per page, as a SQL `LIMIT`.
    #[must_use]
    pub fn limit(self) -> i64 {
        i64::from(self.page_size.get())
    }

    /// Rows before this page, as a SQL `OFFSET`. It saturates at `i64::MAX`; only a page that isn't past the last
    /// ([`Self::is_past`]) is queried, and its offset is below the row count.
    #[must_use]
    pub fn offset(self) -> i64 {
        self.rows_before()
            .and_then(|rows| i64::try_from(rows).ok())
            .unwrap_or(i64::MAX)
    }

    /// Whether this page starts after the last of `total_rows` rows, so it has none.
    #[must_use]
    pub fn is_past(self, total_rows: u64) -> bool {
        self.rows_before().is_none_or(|rows| rows >= total_rows)
    }

    /// Rows before this page, or `None` if that overflows a `u64` (so it's past any row count).
    fn rows_before(self) -> Option<u64> {
        (self.page.get() - 1).checked_mul(u64::from(self.page_size.get()))
    }
}

/// One page of results, with the metadata describing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    pub data: Vec<T>,
    pub request: PageRequest,
    /// Rows matching the query across all pages.
    pub total_rows: u64,
}

impl<T> Page<T> {
    /// A page with no rows: the caller has access to nothing, or asked for a page past the last of
    /// `total_rows` rows.
    #[must_use]
    pub fn empty(request: PageRequest, total_rows: u64) -> Self {
        Self {
            data: Vec::new(),
            request,
            total_rows,
        }
    }

    /// Pages needed to hold every matching row.
    #[must_use]
    pub fn total_pages(&self) -> u64 {
        self.total_rows.div_ceil(u64::from(self.request.page_size.get()))
    }

    /// Converts each row, keeping the metadata.
    #[must_use]
    pub fn map<U>(self, f: impl FnMut(T) -> U) -> Page<U> {
        Page {
            data: self.data.into_iter().map(f).collect(),
            request: self.request,
            total_rows: self.total_rows,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(page: u64, page_size: u32) -> PageRequest {
        PageRequest {
            page: NonZeroU64::new(page).expect("page >= 1"),
            page_size: NonZeroU32::new(page_size).expect("page_size >= 1"),
        }
    }

    #[test]
    fn limit_and_offset() {
        assert_eq!(request(1, 20).offset(), 0);
        assert_eq!(request(3, 20).offset(), 40);
        assert_eq!(request(3, 20).limit(), 20);
    }

    #[test]
    fn a_page_is_past_the_rows_when_it_starts_after_the_last() {
        assert!(request(1, 20).is_past(0));
        assert!(!request(1, 20).is_past(1));
        assert!(!request(2, 20).is_past(21));
        assert!(request(2, 20).is_past(20));
        assert!(request(u64::from(u32::MAX), 100).is_past(u64::from(u32::MAX)));
        assert!(
            request(u64::MAX, 100).is_past(u64::MAX),
            "overflowing the row count is past it"
        );
    }

    #[test]
    fn offset_saturates() {
        assert_eq!(request(u64::MAX, 100).offset(), i64::MAX);
    }

    #[test]
    fn total_pages_rounds_up() {
        let page = |total_rows| Page::<()> {
            data: Vec::new(),
            request: request(1, 20),
            total_rows,
        };
        assert_eq!(page(0).total_pages(), 0);
        assert_eq!(page(20).total_pages(), 1);
        assert_eq!(page(21).total_pages(), 2);
    }

    #[test]
    fn map_keeps_metadata() {
        let page = Page {
            data: vec![1, 2],
            request: request(2, 2),
            total_rows: 5,
        }
        .map(|n| n * 10);
        assert_eq!(page.data, vec![10, 20]);
        assert_eq!(page.total_rows, 5);
        assert_eq!(page.total_pages(), 3);
        let past = Page::<()>::empty(request(3, 20), 25);
        assert_eq!(past.data, vec![]);
        assert_eq!(past.total_pages(), 2);
    }
}
