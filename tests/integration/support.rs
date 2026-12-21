//! Containers and per-test contexts.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use rust_service_template::config;
use rust_service_template::core::authorization::{AuthorizationService, OpenFgaAuthorizationService};
use rust_service_template::todo::service::TodoService;
use rust_service_template::todo_list::service::TodoListService;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool};
use testcontainers::core::wait::ExitWaitStrategy;
use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::runners::{AsyncBuilder, AsyncRunner};
use testcontainers::{ContainerAsync, GenericBuildableImage, GenericImage, ImageExt};
use testcontainers_modules::postgres::Postgres;
use tokio::sync::Mutex;
use uuid::Uuid;

/// Same tags as compose.yaml (scripts/check-image-pins.sh keeps them in step).
const POSTGRES_IMAGE: &str = "postgres:18-alpine";
const OPENFGA_IMAGE: &str = "openfga/openfga:v1.23.1";
/// The database the migrations run in; each test's database is cloned from it.
const TEMPLATE_DATABASE: &str = "todo_template";

/// A test: receives its own context.
pub type Test = (String, fn(TestContext) -> Pin<Box<dyn Future<Output = ()> + Send>>);

/// Lists test functions as [`Test`]s named `module::function`.
macro_rules! tests {
    ($($test:ident),+ $(,)?) => {
        vec![$((
            format!("{}::{}", module_path!().rsplit("::").next().unwrap_or_default(), stringify!($test)),
            (|cx| Box::pin($test(cx))) as fn($crate::support::TestContext) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>,
        )),+]
    };
}
pub(crate) use tests;

/// What a test works with: its own database, and the shared OpenFGA store.
///
/// Tests share the store, so they use fresh ids (and [`user`]s) rather than expecting it empty.
pub struct TestContext {
    /// Connects to the test's own database as the application role, `todo`.
    pub pool: PgPool,
    pub authorization: Arc<dyn AuthorizationService>,
}

impl TestContext {
    pub fn todo_lists(&self) -> TodoListService {
        TodoListService::new(self.pool.clone(), self.authorization.clone())
    }

    pub fn todos(&self) -> TodoService {
        TodoService::new(self.pool.clone(), self.authorization.clone())
    }
}

/// A user id no other test uses.
pub fn user() -> String {
    Uuid::new_v4().simple().to_string()
}

/// The containers shared by every test.
pub struct TestEnv {
    postgres: ContainerAsync<Postgres>,
    openfga: ContainerAsync<GenericImage>,
    admin: PgPool,
    host: String,
    port: u16,
    authorization: Arc<dyn AuthorizationService>,
    /// Serializes `CREATE DATABASE ... TEMPLATE`, which fails if the template is being copied
    /// concurrently.
    clone_lock: Mutex<()>,
}

impl TestEnv {
    /// Starts Postgres and OpenFGA, migrates the template database with the migrations image (db/Dockerfile)
    /// and provisions OpenFGA with the provisioning image (fga/provision).
    pub async fn start() -> Self {
        let network = format!("rst-it-{}", Uuid::new_v4().simple());
        let ((postgres, admin, host, port), (openfga, authorization)) =
            tokio::join!(start_postgres(&network), start_openfga(&network));
        Self {
            postgres,
            openfga,
            admin,
            host,
            port,
            authorization,
            clone_lock: Mutex::new(()),
        }
    }

    /// A context with a new database cloned from the migrated template.
    pub async fn context(&self) -> TestContext {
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
        TestContext {
            pool,
            authorization: self.authorization.clone(),
        }
    }

    /// Removes the containers.
    pub async fn stop(self) {
        self.admin.close().await;
        self.postgres.rm().await.expect("remove Postgres");
        self.openfga.rm().await.expect("remove OpenFGA");
    }
}

fn repository_path(path: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(path)
}

fn split(image: &str) -> (&str, &str) {
    image.rsplit_once(':').expect("image:tag")
}

async fn start_postgres(network: &str) -> (ContainerAsync<Postgres>, PgPool, String, u16) {
    let name = format!("{network}-postgres");
    let (image, tag) = split(POSTGRES_IMAGE);
    let postgres = Postgres::default()
        .with_name(image)
        .with_tag(tag)
        .with_network(network)
        .with_container_name(&name)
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

    let db = repository_path("db");
    let migrations = GenericBuildableImage::new("rust-service-template-migrations", "integration-test")
        .with_dockerfile(db.join("Dockerfile"))
        .with_file(db.join("migrations"), "./migrations")
        .build_image()
        .await
        .expect("build the migrations image")
        .with_wait_for(WaitFor::exit(ExitWaitStrategy::new().with_exit_code(0)))
        .with_network(network)
        .with_env_var(
            "DATABASE_URL",
            format!("postgres://postgres:postgres@{name}:5432/{TEMPLATE_DATABASE}?sslmode=disable"),
        )
        .start()
        .await
        .expect("run migrations (exit code 0)");
    migrations.rm().await.expect("remove the migrations container");

    (postgres, admin, host, port)
}

async fn start_openfga(network: &str) -> (ContainerAsync<GenericImage>, Arc<dyn AuthorizationService>) {
    let name = format!("{network}-openfga");
    let (image, tag) = split(OPENFGA_IMAGE);
    // In-memory storage: the store lives as long as the container.
    let openfga = GenericImage::new(image, tag)
        .with_exposed_port(8081.tcp())
        .with_wait_for(WaitFor::message_on_either_std("starting HTTP server"))
        .with_cmd(["run"])
        .with_network(network)
        .with_container_name(&name)
        .start()
        .await
        .expect("start OpenFGA");

    let fga = repository_path("fga");
    let provision = GenericBuildableImage::new("rust-service-template-fga-provision", "integration-test")
        .with_dockerfile(fga.join("provision/Dockerfile"))
        .with_file(fga.join("provision/provision.sh"), "./provision.sh")
        .build_image()
        .await
        .expect("build the provisioning image")
        .with_wait_for(WaitFor::exit(ExitWaitStrategy::new().with_exit_code(0)))
        .with_network(network)
        .with_copy_to("/model/authorization-model.fga", fga.join("authorization-model.fga"))
        .with_env_var("OPENFGA_API_URL", format!("http://{name}:8080"))
        .start()
        .await
        .expect("provision OpenFGA (exit code 0)");
    provision.rm().await.expect("remove the provisioning container");

    let host = openfga.get_host().await.expect("OpenFGA host");
    let port = openfga.get_host_port_ipv4(8081.tcp()).await.expect("OpenFGA gRPC port");
    let authorization = OpenFgaAuthorizationService::connect(&config::OpenFga {
        api_url: format!("http://{host}:{port}"),
        store_name: "todo".to_owned(),
        store_id: None,
    })
    .await
    .expect("connect to OpenFGA");
    (openfga, Arc::new(authorization))
}

fn options(host: &str, port: u16, user: &str, password: &str, database: &str) -> PgConnectOptions {
    PgConnectOptions::new()
        .host(host)
        .port(port)
        .username(user)
        .password(password)
        .database(database)
}
