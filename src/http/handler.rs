//! Helpers for implementing the generated API traits.

use crate::authn::current_user;
use crate::http::problem::Problem;

/// The signed-in user. Every API route is behind the session middleware, so this only fails if a route is
/// wired without it.
///
/// # Errors
///
/// A 401 outside the session middleware.
pub fn user() -> Result<String, Problem> {
    current_user().ok_or_else(Problem::unauthorized)
}

/// Runs a handler body that returns `Result<Response, Problem>`, so it can use `?`, and turns a [`Problem`] into
/// the operation's response (every generated response enum converts from one).
macro_rules! respond {
    ($body:expr) => {
        match async { $body }.await {
            Ok(response) => response,
            Err(problem) => $crate::http::problem::Problem::into(problem),
        }
    };
}
pub(crate) use respond;
