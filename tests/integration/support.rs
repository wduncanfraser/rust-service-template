//! Containers and per-test databases.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool};
use testcontainers::core::wait::ExitWaitStrategy;
use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::runners::{AsyncBuilder, AsyncRunner};
use testcontainers::{ContainerAsync, GenericBuildableImage, ImageExt};
use testcontainers_modules::postgres::Postgres;
use tokio::sync::Mutex;
use uuid::Uuid;

/// Same tag as compose.yaml (scripts/check-image-pins.sh keeps them in step).
const POSTGRES_IMAGE: &str = "postgres:18-alpine";
/// The database the migrations run in; each test's database is cloned from it.
const TEMPLATE_DATABASE: &str = "todo_template";

/// A test: receives its own migrated database.
pub type Test = (String, fn(TestDb) -> Pin<Box<dyn Future<Output = ()> + Send>>);

/// Lists test functions as [`Test`]s named `module::function`.
macro_rules! tests {
    ($($test:ident),+ $(,)?) => {
        vec![$((
            format!("{}::{}", module_path!().rsplit("::").next().unwrap_or_default(), stringify!($test)),
            (|db| Box::pin($test(db))) as fn($crate::support::TestDb) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>,
        )),+]
    };
}
pub(crate) use tests;

/// A test's own database.
pub struct TestDb {
    /// Connects as the application role, `todo`.
    pub pool: PgPool,
}

/// The containers shared by every test.
pub struct TestEnv {
    postgres: ContainerAsync<Postgres>,
    admin: PgPool,
    host: String,
    port: u16,
    /// Serializes `CREATE DATABASE ... TEMPLATE`, which fails if the template is being copied
    /// concurrently.
    clone_lock: Mutex<()>,
}

impl TestEnv {
    /// Starts Postgres and migrates the template database with the migrations image (db/Dockerfile).
    pub async fn start() -> Self {
        let network = format!("rst-it-{}", Uuid::new_v4().simple());
        let postgres_name = format!("{network}-postgres");
        let (image, tag) = POSTGRES_IMAGE.split_once(':').expect("image:tag");
        let postgres = Postgres::default()
            .with_name(image)
            .with_tag(tag)
            .with_network(&network)
            .with_container_name(&postgres_name)
            .start()
            .await
            .expect("start Postgres");
        let host = postgres.get_host().await.expect("Postgres host").to_string();
        let port = postgres.get_host_port_ipv4(5432.tcp()).await.expect("Postgres port");

        let admin = PgPoolOptions::new()
            .connect_with(options(&host, port, "postgres", "postgres", "postgres"))
            .await
            .expect("connect as postgres");
        for statement in [
            "CREATE ROLE todo LOGIN PASSWORD 'todo'",
            "CREATE DATABASE todo_template OWNER todo",
        ] {
            sqlx::query(statement).execute(&admin).await.expect(statement);
        }

        let db_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("db");
        let migrations = GenericBuildableImage::new("rust-service-template-migrations", "integration-test")
            .with_dockerfile(db_dir.join("Dockerfile"))
            .with_file(db_dir.join("migrations"), "./migrations")
            .build_image()
            .await
            .expect("build the migrations image")
            .with_wait_for(WaitFor::exit(ExitWaitStrategy::new().with_exit_code(0)))
            .with_network(&network)
            .with_env_var(
                "DATABASE_URL",
                format!("postgres://postgres:postgres@{postgres_name}:5432/{TEMPLATE_DATABASE}?sslmode=disable"),
            )
            .start()
            .await
            .expect("run migrations (exit code 0)");
        migrations.rm().await.expect("remove the migrations container");

        Self {
            postgres,
            admin,
            host,
            port,
            clone_lock: Mutex::new(()),
        }
    }

    /// Creates a database cloned from the migrated template.
    pub async fn database(&self) -> TestDb {
        let name = format!("test_{}", Uuid::new_v4().simple());
        {
            let _guard = self.clone_lock.lock().await;
            let statement = format!("CREATE DATABASE {name} TEMPLATE {TEMPLATE_DATABASE} OWNER todo");
            sqlx::query(AssertSqlSafe(statement))
                .execute(&self.admin)
                .await
                .expect("clone the template database");
        }
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect_with(options(&self.host, self.port, "todo", "todo", &name))
            .await
            .expect("connect as todo");
        TestDb { pool }
    }

    /// Removes the containers.
    pub async fn stop(self) {
        self.admin.close().await;
        self.postgres.rm().await.expect("remove Postgres");
    }
}

fn options(host: &str, port: u16, user: &str, password: &str, database: &str) -> PgConnectOptions {
    PgConnectOptions::new()
        .host(host)
        .port(port)
        .username(user)
        .password(password)
        .database(database)
}
