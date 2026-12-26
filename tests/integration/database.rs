//! The pool's time limits: `DATABASE_ACQUIRETIMEOUT` and `DATABASE_STATEMENTTIMEOUT`.

use std::time::{Duration, Instant};

use rust_service_template::config::Config;
use rust_service_template::core::database;

use crate::support::{Test, TestContext, tests};

/// SQLSTATE `query_canceled`: what Postgres reports when `statement_timeout` cancels a statement.
const QUERY_CANCELED: &str = "57014";

pub fn tests() -> Vec<Test> {
    tests! {
        timeouts: [statement_timeout_cancels_long_statements, acquire_timeout_fails_instead_of_waiting],
    }
}

/// A one-connection pool with short limits, built the way the service builds its own, on the test's database.
fn small_pool(cx: &TestContext) -> sqlx::PgPool {
    let config = Config::from_lookup(|name| {
        match name {
            "AUTHENTICATION_OAUTH_CLIENTID" | "AUTHENTICATION_OAUTH_CLIENTSECRET" => "x",
            "AUTHENTICATION_SESSIONSIGNINGKEY" => crate::http_support::SIGNING_KEY,
            "DATABASE_POOLSIZE" => "1",
            "DATABASE_ACQUIRETIMEOUT" => "300ms",
            "DATABASE_STATEMENTTIMEOUT" => "200ms",
            _ => return None,
        }
        .to_owned()
        .into()
    })
    .expect("config");
    database::pool_with((*cx.pool.connect_options()).clone(), &config.database)
}

async fn statement_timeout_cancels_long_statements(cx: TestContext) {
    let pool = small_pool(&cx);
    let error = sqlx::query("SELECT pg_sleep(2)")
        .execute(&pool)
        .await
        .expect_err("cancelled");
    let code = error.as_database_error().and_then(sqlx::error::DatabaseError::code);
    assert_eq!(code.as_deref(), Some(QUERY_CANCELED), "{error:?}");
}

async fn acquire_timeout_fails_instead_of_waiting(cx: TestContext) {
    let pool = small_pool(&cx);
    let _held = pool.acquire().await.expect("the only connection");

    let start = Instant::now();
    let error = sqlx::query("SELECT 1")
        .execute(&pool)
        .await
        .expect_err("no connection free");
    assert!(matches!(error, sqlx::Error::PoolTimedOut), "{error:?}");
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
}
