//! Paging: what a caller asks for, and one page of results.

use std::num::NonZeroU32;

/// The page a caller asks for: a 1-based page number and a page size, both at least 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageRequest {
    pub page: NonZeroU32,
    pub page_size: NonZeroU32,
}

impl PageRequest {
    /// Rows per page, as a SQL `LIMIT`.
    #[must_use]
    pub fn limit(self) -> i64 {
        i64::from(self.page_size.get())
    }

    /// Rows before this page, as a SQL `OFFSET`.
    #[must_use]
    pub fn offset(self) -> i64 {
        i64::from(self.page.get() - 1) * self.limit()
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
    /// A page with no rows, for a caller known to have access to nothing.
    #[must_use]
    pub fn empty(request: PageRequest) -> Self {
        Self {
            data: Vec::new(),
            request,
            total_rows: 0,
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

    fn request(page: u32, page_size: u32) -> PageRequest {
        PageRequest {
            page: NonZeroU32::new(page).expect("page >= 1"),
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
        assert_eq!(Page::<()>::empty(request(1, 20)).data, vec![]);
    }
}
