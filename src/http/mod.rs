//! The HTTP edge shared by every route: Problem Details errors, request ids, access logging, the rewrite of
//! the generated router's rejections and paging parameters.

pub mod contract;
pub mod etag;
pub mod handler;
pub mod idempotency;
pub mod middleware;
pub mod page;
pub mod problem;
pub mod server;
