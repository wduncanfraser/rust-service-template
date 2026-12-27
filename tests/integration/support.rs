//! Containers and per-test contexts.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use redis::aio::ConnectionManager;
use rust_service_template::app::{self, AppState};
use rust_service_template::authn::{Authenticator, DiscordEndpoints, DiscordProvider, SessionStore};
use rust_service_template::config::{self, Config};
use rust_service_template::core::authorization::{
    AuthorizationService, DeleteTuplesJobHandler, OpenFgaAuthorizationService,
};
use rust_service_template::core::idempotency::{Idempotency, PurgeJobHandler};
use rust_service_template::core::jobs::{JobHandler, Kind, Worker};
use rust_service_template::telemetry::{LogLevel, Metrics, Monitoring};
use rust_service_template::todo::api::TodosHandler;
use rust_service_template::todo::service::TodoService;
use rust_service_template::todo_list::api::TodoListsHandler;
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
const VALKEY_IMAGE: &str = "valkey/valkey:9.2-alpine";
const VALKEY_PASSWORD: &str = "valkey";
/// The database the migrations run in; each test's database is cloned from it.
const TEMPLATE_DATABASE: &str = "todo_template";

/// A test: receives its own context.
pub type Test = (String, fn(TestContext) -> Pin<Box<dyn Future<Output = ()>>>);

/// Lists a file's test functions, in groups, as [`Test`]s named `module::group::function`: `todo_list_api`'s
/// `clears_description_with_null` in its `update` group is `todo_list_api::update::clears_description_with_null`.
///
/// ```ignore
/// tests! {
///     create: [creates_a_list, schema_violations_are_400],
///     update: [clears_description_with_null],
/// }
/// ```
macro_rules! tests {
    ($($group:ident: [$($test:ident),+ $(,)?]),+ $(,)?) => {
        vec![$($((
            format!(
                "{}::{}::{}",
                module_path!().rsplit("::").next().unwrap_or_default(),
                stringify!($group),
                stringify!($test),
            ),
            (|cx| Box::pin($test(cx))) as fn($crate::support::TestContext) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()>>>,
        )),+),+]
    };
}
pub(crate) use tests;

/// What a test works with: its own database, and the shared OpenFGA store and Redis.
///
/// Tests share the store and Redis, so they use fresh ids (and [`user`]s) rather than expecting them empty.
pub struct TestContext {
    /// Connects to the test's own database as the application role, `todo`.
    pub pool: PgPool,
    pub authorization: Arc<dyn AuthorizationService>,
    openfga: OpenFgaAuthorizationService,
    redis: ConnectionManager,
    discord: DiscordEndpoints,
    /// Refreshes the Discord stand-in holds, then refuses.
    pub held_refreshes: crate::http_support::HeldRefreshes,
}

impl TestContext {
    pub fn sessions(&self) -> SessionStore {
        SessionStore::new(self.redis.clone())
    }

    /// A connection to the shared Redis, to inspect what the session store wrote.
    pub fn redis(&self) -> ConnectionManager {
        self.redis.clone()
    }

    /// The whole application router, on this context's dependencies.
    pub fn app(&self) -> axum::Router {
        self.app_with_metrics(Metrics::prometheus_only())
    }

    /// [`Self::app`], recording metrics with `metrics`.
    pub fn app_with_metrics(&self, metrics: Metrics) -> axum::Router {
        self.app_with(metrics, self.pool.clone())
    }

    /// [`Self::app`], recording metrics with `metrics` and checking `health_pool` for `/health/ready`.
    pub fn app_with(&self, metrics: Metrics, health_pool: PgPool) -> axum::Router {
        let vars = [
            ("AUTHENTICATION_SESSIONCOOKIENAME", crate::http_support::COOKIE_NAME),
            ("AUTHENTICATION_SESSIONSIGNINGKEY", crate::http_support::SIGNING_KEY),
            ("AUTHENTICATION_OAUTH_CLIENTID", "test-client"),
            ("AUTHENTICATION_OAUTH_CLIENTSECRET", "test-secret"),
            ("AUTHENTICATION_OAUTH_POSTLOGINREDIRECTURL", "http://localhost:5173/"),
            ("CORS_ALLOWEDORIGINS", "http://localhost:5173"),
        ];
        let config = Config::from_lookup(|name| {
            vars.iter()
                .find(|(var, _)| *var == name)
                .map(|(_, value)| (*value).to_owned())
        })
        .expect("test configuration");
        let provider =
            DiscordProvider::new(&config.authentication.oauth, self.discord.clone()).expect("OAuth HTTP client");
        app::router(AppState {
            todo_lists: TodoListsHandler::new(self.todo_lists(), self.todos()),
            todos: TodosHandler::new(self.todos()),
            authenticator: Authenticator::new(&config.authentication, self.sessions(), provider),
            monitoring: Monitoring::new(metrics, health_pool, self.redis.clone(), self.openfga.clone()),
            cors: config.cors,
            max_body_bytes: config.server.max_body_bytes,
            jobs: self.jobs(),
        })
    }

    /// The management router (`/health/live`, `/health/ready`, `/metrics`, `/logging`), on this context's dependencies.
    pub fn management(&self) -> crate::http_support::Client {
        self.management_with(Metrics::prometheus_only(), self.pool.clone())
    }

    /// [`Self::management`], reading metrics from `metrics` and checking `health_pool` for `/health/ready`. Its
    /// `/logging` changes a filter of its own, which no subscriber uses.
    pub fn management_with(&self, metrics: Metrics, health_pool: PgPool) -> crate::http_support::Client {
        let (log_level, filter) = LogLevel::new("info");
        // The handle works only while its layer exists: keep it for the rest of the run.
        Box::leak(Box::new(filter));
        crate::http_support::Client {
            app: app::management_router(
                Monitoring::new(metrics, health_pool, self.redis.clone(), self.openfga.clone()),
                log_level,
            ),
            cookie: None,
        }
    }

    /// A client with no session.
    pub fn anonymous(&self) -> crate::http_support::Client {
        crate::http_support::Client {
            app: self.app(),
            cookie: None,
        }
    }

    /// A client signed in as `user`.
    pub async fn signed_in(&self, user: &str) -> crate::http_support::Client {
        let cookie =
            crate::http_support::session_cookie(&self.sessions(), user, chrono::TimeDelta::days(7), None).await;
        self.anonymous().with_cookie(cookie)
    }

    pub fn todo_lists(&self) -> TodoListService {
        TodoListService::new(self.pool.clone(), self.authorization.clone(), idempotency())
    }

    pub fn todos(&self) -> TodoService {
        TodoService::new(self.pool.clone(), self.authorization.clone(), idempotency())
    }

    /// The application's job handlers, with no worker loops: tests run jobs with [`Self::run_due_jobs`].
    pub fn jobs(&self) -> Worker {
        let handlers: Vec<Arc<dyn JobHandler>> = vec![
            Arc::new(DeleteTuplesJobHandler::new(self.authorization.clone())),
            Arc::new(PurgeJobHandler::new(self.pool.clone(), IDEMPOTENCY_TTL)),
        ];
        Worker::new(
            self.pool.clone(),
            &jobs_config(0),
            Metrics::prometheus_only().meter(),
            handlers,
        )
    }

    /// Runs the jobs that are due, as a worker would. These include the recurring ones, which the first run
    /// registers.
    pub async fn run_due_jobs(&self) -> usize {
        self.jobs().run_due(100).await
    }

    /// Waits until a statement starting with `prefix` is waiting on a lock in this test's database.
    pub async fn wait_until_blocked(&self, prefix: &str) {
        for _ in 0..500 {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT FROM pg_stat_activity
                                 WHERE datname = current_database() AND wait_event_type = 'Lock'
                                   AND query LIKE $1 || '%')",
            )
            .bind(prefix)
            .fetch_one(&self.pool)
            .await
            .expect("pg_stat_activity");
            if blocked {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("no statement starting with {prefix:?} waited on a lock");
    }

    /// How many jobs of `kind` exist, due or not.
    pub async fn job_count(&self, kind: Kind) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM job WHERE kind = $1")
            .bind(kind.name)
            .fetch_one(&self.pool)
            .await
            .expect("job count")
    }
}

/// The default job settings, with `workers` loops.
pub fn jobs_config(workers: usize) -> config::Jobs {
    config::Jobs {
        workers,
        retention: std::time::Duration::from_hours(14 * 24),
        poll_interval: std::time::Duration::from_secs(1),
    }
}

/// The default idempotency key TTL.
pub const IDEMPOTENCY_TTL: std::time::Duration = std::time::Duration::from_hours(24);

/// Idempotency keys with the default TTL.
pub fn idempotency() -> Idempotency {
    Idempotency::new(IDEMPOTENCY_TTL)
}

/// A user id no other test uses.
pub fn user() -> String {
    Uuid::new_v4().simple().to_string()
}

/// The containers shared by every test.
pub struct TestEnv {
    postgres: ContainerAsync<Postgres>,
    openfga_container: ContainerAsync<GenericImage>,
    valkey_container: ContainerAsync<GenericImage>,
    redis: ConnectionManager,
    discord: DiscordEndpoints,
    held_refreshes: crate::http_support::HeldRefreshes,
    admin: PgPool,
    host: String,
    port: u16,
    openfga: OpenFgaAuthorizationService,
    /// Serializes `CREATE DATABASE ... TEMPLATE`, which fails if the template is being copied
    /// concurrently.
    clone_lock: Mutex<()>,
}

impl TestEnv {
    /// Starts Postgres, OpenFGA and Valkey, migrates the template database with the migrations image
    /// (db/Dockerfile), provisions OpenFGA with the provisioning image (fga/provision), and serves a stand-in
    /// for Discord's OAuth endpoints.
    pub async fn start() -> Self {
        let network = format!("rst-it-{}", Uuid::new_v4().simple());
        let (
            (postgres, admin, host, port),
            (openfga_container, openfga),
            (valkey_container, redis),
            (discord, held_refreshes),
        ) = tokio::join!(
            start_postgres(&network),
            start_openfga(&network),
            start_valkey(),
            crate::http_support::start_discord()
        );
        Self {
            postgres,
            openfga_container,
            valkey_container,
            redis,
            discord,
            held_refreshes,
            admin,
            host,
            port,
            openfga,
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
            authorization: Arc::new(self.openfga.clone()),
            openfga: self.openfga.clone(),
            redis: self.redis.clone(),
            discord: self.discord.clone(),
            held_refreshes: self.held_refreshes.clone(),
        }
    }

    /// Removes the containers.
    pub async fn stop(self) {
        self.admin.close().await;
        self.postgres.rm().await.expect("remove Postgres");
        self.openfga_container.rm().await.expect("remove OpenFGA");
        self.valkey_container.rm().await.expect("remove Valkey");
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

async fn start_openfga(network: &str) -> (ContainerAsync<GenericImage>, OpenFgaAuthorizationService) {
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
    let authorization = OpenFgaAuthorizationService::new(&config::OpenFga {
        api_url: format!("http://{host}:{port}"),
        store_name: "todo".to_owned(),
        store_id: None,
    })
    .expect("OpenFGA URL");
    (openfga, authorization)
}

async fn start_valkey() -> (ContainerAsync<GenericImage>, ConnectionManager) {
    let (image, tag) = split(VALKEY_IMAGE);
    let valkey = GenericImage::new(image, tag)
        .with_exposed_port(6379.tcp())
        .with_wait_for(WaitFor::message_on_stdout("Ready to accept connections"))
        .with_cmd(["valkey-server", "--requirepass", VALKEY_PASSWORD])
        .start()
        .await
        .expect("start Valkey");
    let host = valkey.get_host().await.expect("Valkey host");
    let port = valkey.get_host_port_ipv4(6379.tcp()).await.expect("Valkey port");
    let url = format!("redis://:{VALKEY_PASSWORD}@{host}:{port}");
    let connection = redis::Client::open(url)
        .expect("Valkey URL")
        .get_connection_manager()
        .await
        .expect("connect to Valkey");
    (valkey, connection)
}

fn options(host: &str, port: u16, user: &str, password: &str, database: &str) -> PgConnectOptions {
    PgConnectOptions::new()
        .host(host)
        .port(port)
        .username(user)
        .password(password)
        .database(database)
}
