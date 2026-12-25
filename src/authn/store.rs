//! Sessions in Redis.

use std::time::Duration;

use chrono::Utc;
use redis::AsyncCommands;
use redis::aio::ConnectionManager;

use super::session::UserSession;

/// Stores a refreshed session only if the stored one still has the refresh token the refresh used. KEYS: the
/// session, the user's index. ARGV: that refresh token, the new session, its expiry and the current time in epoch
/// milliseconds, the session id. One script, so nothing changes the session between the check and the write.
const REPLACE_REFRESHED_SCRIPT: &str = r"
local current = redis.call('GET', KEYS[1])
if not current or cjson.decode(current).refreshToken ~= ARGV[1] then return 0 end
redis.call('SET', KEYS[1], ARGV[2], 'PXAT', ARGV[3])
redis.call('ZREMRANGEBYSCORE', KEYS[2], '-inf', ARGV[4])
redis.call('ZADD', KEYS[2], ARGV[3], ARGV[5])
redis.call('PEXPIREAT', KEYS[2], ARGV[3], 'NX')
redis.call('PEXPIREAT', KEYS[2], ARGV[3], 'GT')
return 1
";

/// How long a store call may take in all. The connection reconnects with retries (as after a Valkey restart), and
/// each command has its own timeout; this caps their sum, so an unreachable Valkey fails the request after 3 seconds
/// instead of holding it through every reconnect attempt.
const SESSION_STORE_TIMEOUT: Duration = Duration::from_secs(3);

/// A session store operation failed.
#[derive(Debug, thiserror::Error)]
pub enum SessionStoreError {
    #[error("session store request failed")]
    Redis(#[from] redis::RedisError),
    #[error("stored session is malformed")]
    Decode(#[from] serde_json::Error),
    #[error("session store request timed out")]
    Timeout,
}

/// Keeps sessions in Redis.
///
/// Each method gives up after 3 seconds in all, reconnects included.
///
/// Each method is one client span, named for its main command, with `db.system.name = "redis"`.
///
/// Each session is stored at `session:<id>`, expiring with its token, and indexed per user in the sorted set
/// `user:<user-id>:sessions`, scored by expiry in epoch milliseconds, so a user's live sessions can be listed. The
/// index expires with the user's last session, so it doesn't outlive them.
#[derive(Clone)]
pub struct SessionStore {
    connection: ConnectionManager,
}

impl std::fmt::Debug for SessionStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionStore")
    }
}

impl SessionStore {
    #[must_use]
    pub fn new(connection: ConnectionManager) -> Self {
        Self { connection }
    }

    /// Stores the session under `id` and indexes it against its user. The write also drops expired entries from the
    /// user's index, and moves the index's expiry to the session's if that's later: `NX` sets it on an index with no
    /// expiry, `GT` only ever extends it, so a session that ends sooner never shortens it.
    ///
    /// # Errors
    ///
    /// Fails if Redis does.
    #[tracing::instrument(
        name = "SET",
        skip_all,
        fields(otel.kind = "client", db.system.name = "redis", db.operation.name = "SET")
    )]
    pub async fn write(&self, id: &str, session: &UserSession) -> Result<(), SessionStoreError> {
        bounded(async {
            let value = serde_json::to_string(session)?;
            let expires_at = u64::try_from(session.expiration.timestamp()).unwrap_or(0);
            #[allow(clippy::cast_precision_loss)] // epoch milliseconds fit an f64 exactly until the year 287396
            let score = session.expiration.timestamp_millis() as f64;
            let index = user_sessions_key(&session.user_id);
            let index_expires_at = session.expiration.timestamp_millis();
            redis::pipe()
                .atomic()
                .set_options(
                    session_key(id),
                    value,
                    redis::SetOptions::default().with_expiration(redis::SetExpiry::EXAT(expires_at)),
                )
                .ignore()
                .zrembyscore(&index, "-inf", Utc::now().timestamp_millis())
                .ignore()
                .zadd(&index, id, score)
                .ignore()
                .cmd("PEXPIREAT")
                .arg(&index)
                .arg(index_expires_at)
                .arg("NX")
                .ignore()
                .cmd("PEXPIREAT")
                .arg(&index)
                .arg(index_expires_at)
                .arg("GT")
                .ignore()
                .query_async::<()>(&mut self.connection.clone())
                .await?;
            Ok(())
        })
        .await
    }

    /// Stores `session`, a refresh of the one stored under `id`, only if that one is still stored with
    /// `previous_refresh_token`, the refresh token the refresh used. A session deleted in the meantime (a logout)
    /// stays deleted, and one another request refreshed first is kept. It indexes the session like [`Self::write`].
    ///
    /// Returns whether it stored the session.
    ///
    /// # Errors
    ///
    /// Fails if Redis does.
    #[tracing::instrument(
        name = "EVAL",
        skip_all,
        fields(otel.kind = "client", db.system.name = "redis", db.operation.name = "EVAL")
    )]
    pub async fn replace_refreshed(
        &self,
        id: &str,
        previous_refresh_token: &str,
        session: &UserSession,
    ) -> Result<bool, SessionStoreError> {
        bounded(async {
            let value = serde_json::to_string(session)?;
            let replaced: i64 = redis::cmd("EVAL")
                .arg(REPLACE_REFRESHED_SCRIPT)
                .arg(2)
                .arg(session_key(id))
                .arg(user_sessions_key(&session.user_id))
                .arg(previous_refresh_token)
                .arg(value)
                .arg(session.expiration.timestamp_millis())
                .arg(Utc::now().timestamp_millis())
                .arg(id)
                .query_async(&mut self.connection.clone())
                .await?;
            Ok(replaced == 1)
        })
        .await
    }

    /// The session stored under `id`, if any.
    ///
    /// # Errors
    ///
    /// Fails if Redis does or the stored value can't be decoded.
    #[tracing::instrument(
        name = "GET",
        skip_all,
        fields(otel.kind = "client", db.system.name = "redis", db.operation.name = "GET")
    )]
    pub async fn read(&self, id: &str) -> Result<Option<UserSession>, SessionStoreError> {
        bounded(async {
            let value: Option<String> = self.connection.clone().get(session_key(id)).await?;
            Ok(value.map(|value| serde_json::from_str(&value)).transpose()?)
        })
        .await
    }

    /// Deletes the session and its index entry. A missing session isn't an error.
    ///
    /// # Errors
    ///
    /// Fails if Redis does.
    #[tracing::instrument(
        name = "DEL",
        skip_all,
        fields(otel.kind = "client", db.system.name = "redis", db.operation.name = "DEL")
    )]
    pub async fn invalidate(&self, id: &str) -> Result<(), SessionStoreError> {
        bounded(async {
            let Some(session) = self.read(id).await? else {
                return Ok(());
            };
            redis::pipe()
                .atomic()
                .zrem(user_sessions_key(&session.user_id), id)
                .ignore()
                .del(session_key(id))
                .ignore()
                .query_async::<()>(&mut self.connection.clone())
                .await?;
            Ok(())
        })
        .await
    }

    /// The user's live sessions, pruning expired index entries first.
    ///
    /// # Errors
    ///
    /// Fails if Redis does or a stored value can't be decoded.
    #[tracing::instrument(
        name = "ZRANGE",
        skip_all,
        fields(otel.kind = "client", db.system.name = "redis", db.operation.name = "ZRANGE")
    )]
    pub async fn list_by_user(&self, user_id: &str) -> Result<Vec<UserSession>, SessionStoreError> {
        bounded(async {
            let mut connection = self.connection.clone();
            let key = user_sessions_key(user_id);
            let () = connection
                .zrembyscore(&key, "-inf", Utc::now().timestamp_millis())
                .await?;
            let ids: Vec<String> = connection.zrange(&key, 0, -1).await?;
            if ids.is_empty() {
                return Ok(Vec::new());
            }
            let keys: Vec<String> = ids.iter().map(|id| session_key(id)).collect();
            let values: Vec<Option<String>> = redis::cmd("MGET").arg(&keys).query_async(&mut connection).await?;
            // A session can expire between ZRANGE and MGET.
            values
                .into_iter()
                .flatten()
                .map(|value| serde_json::from_str(&value).map_err(SessionStoreError::from))
                .collect()
        })
        .await
    }
}

/// Runs a store call, giving up after [`SESSION_STORE_TIMEOUT`].
async fn bounded<T>(call: impl Future<Output = Result<T, SessionStoreError>>) -> Result<T, SessionStoreError> {
    tokio::time::timeout(SESSION_STORE_TIMEOUT, call)
        .await
        .map_err(|_| SessionStoreError::Timeout)?
}

fn session_key(id: &str) -> String {
    format!("session:{id}")
}

fn user_sessions_key(user_id: &str) -> String {
    format!("user:{user_id}:sessions")
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::app::session_store_connection;

    /// A Valkey that refuses connections fails a store call after [`SESSION_STORE_TIMEOUT`], not after every
    /// reconnect attempt.
    #[tokio::test]
    async fn a_store_call_gives_up_after_the_timeout() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("address").port();
        drop(listener); // nothing listens there now
        let connection =
            session_store_connection(redis::Client::open(format!("redis://127.0.0.1:{port}")).expect("client"))
                .expect("connection");

        let start = Instant::now();
        let result = SessionStore::new(connection).read("session-id").await;

        assert!(matches!(result, Err(SessionStoreError::Timeout)), "{result:?}");
        let elapsed = start.elapsed();
        assert!(
            elapsed >= SESSION_STORE_TIMEOUT && elapsed < SESSION_STORE_TIMEOUT + Duration::from_millis(500),
            "{elapsed:?}"
        );
    }
}
