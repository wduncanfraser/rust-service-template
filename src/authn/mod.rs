//! Authentication: Discord OAuth 2.0 login, server-side sessions in Valkey behind an HMAC-signed cookie, and
//! the middleware that lets only signed-in requests through.

mod discord;
mod routes;
mod session;
mod store;

pub use discord::{DiscordEndpoints, DiscordProvider, OAuthError};
pub use routes::{Authenticator, current_user, require_session};
pub use session::{Signer, UserSession};
pub use store::{SessionStore, SessionStoreError};
