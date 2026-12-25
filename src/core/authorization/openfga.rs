//! [`AuthorizationService`] backed by OpenFGA, over gRPC.

use async_trait::async_trait;
use openfga_client::client::{
    ConflictBehavior, OpenFgaClient, OpenFgaServiceClient, ReadAuthorizationModelsRequest, ReadRequestTupleKey,
    TupleKey, TupleKeyWithoutCondition, WriteOptions,
};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use openfga_client::tonic::metadata::{MetadataKey, MetadataMap, MetadataValue};
use openfga_client::tonic::service::Interceptor;
use openfga_client::tonic::service::interceptor::InterceptedService;
use openfga_client::tonic::transport::{Channel, Endpoint};
use openfga_client::tonic::{Request, Status};
use opentelemetry::propagation::Injector;
use tokio::sync::OnceCell;
use tracing::{Instrument as _, Span};
use uuid::Uuid;

use super::child_links::{ChildLink, child_links};
use super::{
    AuthorizationFailure, AuthorizationService, CheckError, Forbidden, Permission, Resource, ResourceType, Tuple,
};
use crate::config;
use crate::telemetry::http::inject_current_context;

/// How long connecting to OpenFGA may take. tonic has no timeouts of its own, so an OpenFGA that doesn't answer would
/// otherwise hold the request.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long one call to OpenFGA may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// OpenFGA's default cap on tuples per write request (`OPENFGA_MAX_TUPLES_PER_WRITE`). Cleanup can exceed
/// it, so [`AuthorizationService::delete_all_tuples_for`] deletes in chunks of this size.
const MAX_TUPLES_PER_WRITE: usize = 100;
/// OpenFGA's maximum page size for reads.
const READ_PAGE_SIZE: i32 = 100;
/// Bounds a read of every tuple involving one resource (100 tuples a page).
const MAX_READ_PAGES: u32 = 10_000;

/// The gRPC channel to OpenFGA, with [`TraceContext`] on every request.
type Transport = InterceptedService<Channel, TraceContext>;

/// Puts the current trace context (an `openfga.*` span, while one runs) on each request to OpenFGA, so its own spans
/// can join the caller's trace.
#[derive(Debug, Clone, Copy)]
struct TraceContext;

impl Interceptor for TraceContext {
    fn call(&mut self, mut request: Request<()>) -> Result<Request<()>, Status> {
        inject_current_context(&mut MetadataInjector(request.metadata_mut()));
        Ok(request)
    }
}

/// Writes propagation fields into gRPC metadata. A field that isn't valid metadata is skipped.
struct MetadataInjector<'a>(&'a mut MetadataMap);

impl Injector for MetadataInjector<'_> {
    fn set(&mut self, key: &str, value: String) {
        if let (Ok(key), Ok(value)) = (MetadataKey::from_bytes(key.as_bytes()), MetadataValue::try_from(value)) {
            self.0.insert(key, value);
        }
    }
}

/// The OpenFGA URL is invalid, or the store and model couldn't be resolved.
#[derive(Debug, thiserror::Error)]
pub enum OpenFgaSetupError {
    #[error("invalid OpenFGA URL {url:?}")]
    InvalidUrl {
        url: String,
        #[source]
        source: openfga_client::tonic::transport::Error,
    },
    #[error("find OpenFGA store {name:?}")]
    FindStore {
        name: String,
        #[source]
        source: openfga_client::error::Error,
    },
    #[error("OpenFGA store {0:?} not found: run provisioning (fga/provision) first")]
    StoreNotFound(String),
    #[error("read the OpenFGA authorization models")]
    ReadModels(#[source] openfga_client::tonic::Status),
    #[error("OpenFGA store {0} has no authorization model: run provisioning (fga/provision) first")]
    NoModel(String),
}

/// [`AuthorizationService`] backed by an OpenFGA store.
///
/// The store and its latest authorization model are resolved on first use rather than at startup, so the service
/// starts while OpenFGA is down or not yet provisioned; `/health/ready` reports it unready until they resolve (see
/// [`Self::ping`]). A failed resolution fails that call and is retried by the next one. Once resolved they're
/// pinned for every request: provisioning a new model version takes effect at the next start.
#[derive(Debug, Clone)]
pub struct OpenFgaAuthorizationService {
    service: OpenFgaServiceClient<Transport>,
    store_name: String,
    store_id: Option<String>,
    pinned: Arc<OnceCell<Pinned>>,
}

/// The client for the pinned store and model, and the [`ChildLink`]s the model declares, keyed by the type they point
/// at.
#[derive(Debug)]
struct Pinned {
    client: OpenFgaClient<Transport>,
    child_links: HashMap<String, Vec<ChildLink>>,
}

impl OpenFgaAuthorizationService {
    /// Builds the service without contacting OpenFGA: the connection opens on first use.
    ///
    /// # Errors
    ///
    /// Fails if the URL is invalid.
    pub fn new(config: &config::OpenFga) -> Result<Self, OpenFgaSetupError> {
        let endpoint = Endpoint::from_shared(config.api_url.clone())
            .map_err(|source| OpenFgaSetupError::InvalidUrl {
                url: config.api_url.clone(),
                source,
            })?
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(CALL_TIMEOUT);
        Ok(Self {
            service: OpenFgaServiceClient::with_interceptor(endpoint.connect_lazy(), TraceContext),
            store_name: config.store_name.clone(),
            store_id: config.store_id.clone(),
            pinned: Arc::default(),
        })
    }

    /// Succeeds if OpenFGA answers with the store and model resolved, resolving them first if they aren't yet.
    /// It backs the `openfga` health check.
    ///
    /// # Errors
    ///
    /// Fails if OpenFGA doesn't answer, or the store or model can't be resolved.
    pub async fn ping(&self) -> Result<(), AuthorizationFailure> {
        let client = self.client().await?;
        self.service
            .clone()
            .read_authorization_models(ReadAuthorizationModelsRequest {
                store_id: client.store_id().to_owned(),
                page_size: Some(1),
                continuation_token: String::new(),
            })
            .await
            .map(drop)
            .map_err(|e| AuthorizationFailure::new("ping", e))
    }

    /// The client for the pinned store and model, resolving them on first use.
    async fn client(&self) -> Result<&OpenFgaClient<Transport>, AuthorizationFailure> {
        Ok(&self.pinned().await?.client)
    }

    /// The pinned store and model, resolving them on first use.
    async fn pinned(&self) -> Result<&Pinned, AuthorizationFailure> {
        self.pinned
            .get_or_try_init(|| self.resolve())
            .await
            .map_err(|e| AuthorizationFailure::new("resolve the store and model", e))
    }

    async fn resolve(&self) -> Result<Pinned, OpenFgaSetupError> {
        let mut service = self.service.clone();
        let store_id = match &self.store_id {
            Some(id) => id.clone(),
            None => {
                service
                    .get_store_by_name(&self.store_name)
                    .await
                    .map_err(|source| OpenFgaSetupError::FindStore {
                        name: self.store_name.clone(),
                        source,
                    })?
                    .ok_or_else(|| OpenFgaSetupError::StoreNotFound(self.store_name.clone()))?
                    .id
            }
        };

        // Models are listed newest first.
        let latest = service
            .read_authorization_models(ReadAuthorizationModelsRequest {
                store_id: store_id.clone(),
                page_size: Some(1),
                continuation_token: String::new(),
            })
            .await
            .map_err(OpenFgaSetupError::ReadModels)?
            .into_inner()
            .authorization_models
            .into_iter()
            .next()
            .ok_or_else(|| OpenFgaSetupError::NoModel(store_id.clone()))?;

        Ok(Pinned {
            client: service.into_client(&store_id, &latest.id),
            child_links: child_links(&latest),
        })
    }

    async fn allowed(
        &self,
        user_id: &str,
        permission: Permission,
        resource: Resource,
    ) -> Result<bool, AuthorizationFailure> {
        self.client()
            .await?
            .check_simple(TupleKeyWithoutCondition {
                user: user(user_id),
                relation: permission.relation().to_owned(),
                object: object(resource),
            })
            .await
            .map_err(|e| AuthorizationFailure::new("check", e))
    }

    /// Reads every tuple matching `filter`.
    async fn read_all(
        &self,
        filter: ReadRequestTupleKey,
    ) -> Result<Vec<TupleKeyWithoutCondition>, AuthorizationFailure> {
        let tuples = self
            .client()
            .await?
            .read_all_pages(Some(filter), READ_PAGE_SIZE, MAX_READ_PAGES)
            .await
            .map_err(|e| AuthorizationFailure::new("read", e))?;
        Ok(tuples
            .into_iter()
            .filter_map(|tuple| tuple.key)
            .map(|key| TupleKeyWithoutCondition {
                user: key.user,
                relation: key.relation,
                object: key.object,
            })
            .collect())
    }

    /// Deletes `keys` in chunks, one OpenFGA transaction each. Already-missing tuples are ignored, so a retry
    /// after a partial failure converges.
    async fn delete_chunked(&self, keys: Vec<TupleKeyWithoutCondition>) -> Result<(), AuthorizationFailure> {
        let options = WriteOptions {
            on_duplicate: ConflictBehavior::Fail,
            on_missing: ConflictBehavior::Ignore,
        };
        for chunk in keys.chunks(MAX_TUPLES_PER_WRITE) {
            self.client()
                .await?
                .write_with_options(None, chunk.to_vec(), options)
                .await
                .map_err(|e| AuthorizationFailure::new("delete", e))?;
        }
        Ok(())
    }
}

#[async_trait]
impl AuthorizationService for OpenFgaAuthorizationService {
    /// A denied permission is followed by a `can_read` check, to tell "no access at all" (`NotFound`) from
    /// "can see it, can't do this" (`Forbidden`).
    async fn check(&self, user_id: &str, permission: Permission, resource: Resource) -> Result<(), CheckError> {
        let span = tracing::info_span!("openfga.check", otel.kind = "client", otel.status_code = tracing::field::Empty, openfga.object = %object(resource), openfga.relation = permission.relation());
        traced(span, async {
            if self.allowed(user_id, permission, resource).await? {
                return Ok(());
            }
            // When the denied permission was can_read itself, there's nothing more to learn.
            if permission != Permission::CanRead && self.allowed(user_id, Permission::CanRead, resource).await? {
                return Err(CheckError::Forbidden(Forbidden { resource, permission }));
            }
            Err(CheckError::NotFound)
        })
        .await
    }

    /// Uses OpenFGA's `ListObjects`, which caps its result (1000 objects by default). That's fine at this
    /// template's scale, but not for a service where a user can reach many resources. There, keep a
    /// "who can see what" table in the database, synced from OpenFGA's change feed (`ReadChanges`), and join
    /// it into the listing query instead.
    async fn list_resource_ids(
        &self,
        user_id: &str,
        permission: Permission,
        resource_type: ResourceType,
    ) -> Result<Vec<Uuid>, AuthorizationFailure> {
        let type_name = resource_type.model_name();
        let span = tracing::info_span!("openfga.listObjects", otel.kind = "client", otel.status_code = tracing::field::Empty, openfga.type = type_name, openfga.relation = permission.relation());
        traced(span, async {
            let objects = self
                .client()
                .await?
                .list_objects(type_name, permission.relation(), user(user_id), None, None)
                .await
                .map_err(|e| AuthorizationFailure::new("list objects", e))?
                .into_inner()
                .objects;
            objects
                .iter()
                .map(|object| {
                    object
                        .strip_prefix(type_name)
                        .and_then(|rest| rest.strip_prefix(':'))
                        .and_then(|id| Uuid::parse_str(id).ok())
                        .ok_or_else(|| {
                            AuthorizationFailure::new("list objects", format!("unexpected object {object:?}"))
                        })
                })
                .collect()
        })
        .await
    }

    async fn write_tuples(&self, tuples: &[Tuple]) -> Result<(), AuthorizationFailure> {
        let keys: Vec<TupleKey> = tuples.iter().map(tuple_key).collect();
        traced(client_span("openfga.writeTuples"), async {
            self.client()
                .await?
                .write(keys, None)
                .await
                .map_err(|e| AuthorizationFailure::new("write", e))
        })
        .await
    }

    async fn delete_tuples(&self, tuples: &[Tuple]) -> Result<(), AuthorizationFailure> {
        let keys: Vec<TupleKeyWithoutCondition> = tuples.iter().map(tuple_key).map(without_condition).collect();
        traced(client_span("openfga.deleteTuples"), async {
            self.client()
                .await?
                .write(None, keys)
                .await
                .map_err(|e| AuthorizationFailure::new("delete", e))
        })
        .await
    }

    /// Not atomic: reads the tuples, then deletes them in chunks of [`MAX_TUPLES_PER_WRITE`]. A failure after
    /// some chunks leaves the resource partly cleaned up until it's retried; it's idempotent, and the
    /// [`super::DeleteTuplesJobHandler`] job retries it.
    async fn delete_all_tuples_for(&self, resource_type: ResourceType, id: Uuid) -> Result<(), AuthorizationFailure> {
        let object = format!("{}:{id}", resource_type.model_name());
        let span = tracing::info_span!("openfga.deleteAllTuplesFor", otel.kind = "client", otel.status_code = tracing::field::Empty, openfga.object = %object);
        traced(span, async {
            // First the links pointing at the resource from other resources (e.g. its todos' parent_list),
            // derived from the model. This is the large set, and none of it grants access to the resource itself.
            let links = self.pinned().await?.child_links.get(resource_type.model_name());
            for link in links.into_iter().flatten() {
                let tuples = self
                    .read_all(ReadRequestTupleKey {
                        user: link.user(&object),
                        relation: link.relation.clone(),
                        object: format!("{}:", link.object_type),
                    })
                    .await?;
                self.delete_chunked(tuples).await?;
            }
            // Then the relations held on the resource, reached only once the links are gone, so a partial
            // failure never removes the caller's own grant first.
            let relations = self
                .read_all(ReadRequestTupleKey {
                    user: String::new(),
                    relation: String::new(),
                    object,
                })
                .await?;
            self.delete_chunked(relations).await
        })
        .await
    }
}

/// A client span for an OpenFGA call with no attributes of its own.
fn client_span(name: &'static str) -> Span {
    tracing::info_span!(
        "openfga",
        otel.name = name,
        otel.kind = "client",
        otel.status_code = tracing::field::Empty
    )
}

/// Whether an error is an infrastructure failure, which marks the span as failed. Permission outcomes
/// (`NotFound`, `Forbidden`) aren't.
trait Failure {
    fn is_failure(&self) -> bool;
}

impl Failure for AuthorizationFailure {
    fn is_failure(&self) -> bool {
        true
    }
}

impl Failure for CheckError {
    fn is_failure(&self) -> bool {
        matches!(self, Self::Failed(_))
    }
}

/// Runs `future` in `span`, marking the span failed if the future returns a [`Failure`].
async fn traced<T, E: Failure>(span: Span, future: impl Future<Output = Result<T, E>>) -> Result<T, E> {
    let result = future.instrument(span.clone()).await;
    if result.as_ref().is_err_and(Failure::is_failure) {
        span.record("otel.status_code", "ERROR");
    }
    result
}

fn object(resource: Resource) -> String {
    format!("{}:{}", resource.resource_type().model_name(), resource.id())
}

/// The OpenFGA user for `user_id`.
///
/// This trusts `user_id` to be a valid OpenFGA object id: no whitespace, `:` or `#`. The OAuth subject (a
/// Discord snowflake) is; an identity provider with richer subjects needs them encoded first, or OpenFGA
/// rejects the tuples.
fn user(user_id: &str) -> String {
    format!("user:{user_id}")
}

/// The OpenFGA key for a tuple.
///
/// A resource link isn't laid out like a user relation: `parent_list` is defined on `type todo` and points at
/// a `todo_list`, so the child (the todo) is the object and the parent is the user:
/// `todo:<child>#parent_list@todo_list:<parent>`. Swapped, the model rejects the tuple.
fn tuple_key(tuple: &Tuple) -> TupleKey {
    let (user, relation, object) = match tuple {
        Tuple::User {
            user_id,
            relation,
            resource,
        } => (self::user(user_id), relation, self::object(*resource)),
        Tuple::Resource {
            child,
            relation,
            parent,
        } => (self::object(*parent), relation, self::object(*child)),
    };
    TupleKey {
        user,
        relation: relation.name().to_owned(),
        object,
        condition: None,
    }
}

fn without_condition(key: TupleKey) -> TupleKeyWithoutCondition {
    TupleKeyWithoutCondition {
        user: key.user,
        relation: key.relation,
        object: key.object,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::authorization::Relation;
    use opentelemetry::trace::{TraceContextExt as _, TracerProvider as _};
    use opentelemetry_sdk::trace::SdkTracerProvider;
    use tracing_opentelemetry::OpenTelemetrySpanExt as _;
    use tracing_subscriber::layer::SubscriberExt as _;

    #[test]
    fn requests_carry_the_current_trace_context() {
        let provider = SdkTracerProvider::builder().build();
        let subscriber =
            tracing_subscriber::registry().with(tracing_opentelemetry::layer().with_tracer(provider.tracer("test")));
        tracing::subscriber::with_default(subscriber, || {
            let traceparent = |request: Request<()>| {
                request
                    .metadata()
                    .get("traceparent")
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned)
            };
            let span = tracing::info_span!("openfga");
            let trace_id = span.context().span().span_context().trace_id().to_string();

            let inside = span.in_scope(|| TraceContext.call(Request::new(())));
            let outside = TraceContext.call(Request::new(()));

            let inside = inside.ok().and_then(traceparent).unwrap_or_default();
            assert!(inside.contains(&trace_id), "{inside} carries trace {trace_id}");
            assert_eq!(outside.ok().and_then(traceparent), None, "no span, no trace context");
        });
    }

    #[test]
    fn parent_links_put_the_child_in_the_object() {
        let list = Uuid::new_v4();
        let todo = Uuid::new_v4();
        let key = tuple_key(&Tuple::Resource {
            child: Resource::Todo {
                id: todo,
                list_id: list,
            },
            relation: Relation::ParentList,
            parent: Resource::TodoList(list),
        });
        assert_eq!(
            (key.user, key.relation.as_str(), key.object),
            (format!("todo_list:{list}"), "parent_list", format!("todo:{todo}"))
        );
    }

    #[test]
    fn user_relations_put_the_user_in_the_user() {
        let list = Uuid::new_v4();
        let key = tuple_key(&Tuple::User {
            user_id: "1234".to_owned(),
            relation: Relation::Owner,
            resource: Resource::TodoList(list),
        });
        assert_eq!(
            (key.user.as_str(), key.relation.as_str(), key.object),
            ("user:1234", "owner", format!("todo_list:{list}"))
        );
    }
}
