//! The job that deletes a destroyed resource's tuples.

use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{AuthorizationService, Resource, ResourceType};
use crate::core::jobs::{JobError, JobHandler, Kind};

/// The kind of [`DeleteTuplesJobHandler`]. It has 100 attempts: with the one-hour backoff cap, it keeps retrying for about
/// 2–4 days, so it outlasts a long OpenFGA outage. It's idempotent and cheap, so retrying costs little.
pub const DELETE_TUPLES_KIND: Kind = Kind::new("authorization.delete_tuples").with_max_attempts(100);

/// Deletes every tuple involving a destroyed resource ([`AuthorizationService::delete_all_tuples_for`]).
///
/// Services enqueue it in the transaction that deletes the row, so the row and its cleanup commit together, and the
/// OpenFGA calls run after commit, retried until they succeed. Until then the leftover tuples are harmless: listings
/// only return resources whose rows exist, and a request for a deleted one passes its check but finds no row, so it's
/// a 404 (adding a todo to a deleted list fails on the list's foreign key, also a 404).
#[derive(Debug)]
pub struct DeleteTuplesJobHandler {
    authorization: Arc<dyn AuthorizationService>,
}

impl DeleteTuplesJobHandler {
    #[must_use]
    pub fn new(authorization: Arc<dyn AuthorizationService>) -> Self {
        Self { authorization }
    }

    /// The payload of a job for `resource`.
    ///
    /// # Panics
    ///
    /// Never: the payload is a name and an id.
    #[must_use]
    pub fn payload(resource: Resource) -> serde_json::Value {
        let payload = Payload {
            resource_type: resource.resource_type().model_name().to_owned(),
            id: resource.id(),
        };
        serde_json::to_value(payload).expect("the payload serializes")
    }
}

/// `{"type":"<type>","id":"<uuid>"}`: the resource's type, as named in the authorization model, and its id. That's
/// all a deletion needs, so it's the same for every resource type.
#[derive(Debug, Serialize, Deserialize)]
struct Payload {
    #[serde(rename = "type")]
    resource_type: String,
    id: Uuid,
}

#[async_trait]
impl JobHandler for DeleteTuplesJobHandler {
    fn kind(&self) -> Kind {
        DELETE_TUPLES_KIND
    }

    async fn handle(&self, payload: serde_json::Value) -> Result<(), JobError> {
        let payload: Payload = serde_json::from_value(payload)?;
        let resource_type = ResourceType::from_model_name(&payload.resource_type)
            .ok_or_else(|| format!("unknown resource type {:?}", payload.resource_type))?;
        Ok(self
            .authorization
            .delete_all_tuples_for(resource_type, payload.id)
            .await?)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::core::authorization::{AuthorizationFailure, CheckError, Permission, Tuple};

    /// Records `delete_all_tuples_for` calls; nothing else is used.
    #[derive(Debug, Default)]
    struct Recording(Mutex<Vec<(ResourceType, Uuid)>>);

    #[async_trait]
    impl AuthorizationService for Recording {
        async fn check(&self, _: &str, _: Permission, _: Resource) -> Result<(), CheckError> {
            unimplemented!()
        }
        async fn list_resource_ids(
            &self,
            _: &str,
            _: Permission,
            _: ResourceType,
        ) -> Result<Vec<Uuid>, AuthorizationFailure> {
            unimplemented!()
        }
        async fn write_tuples(&self, _: &[Tuple]) -> Result<(), AuthorizationFailure> {
            unimplemented!()
        }
        async fn delete_tuples(&self, _: &[Tuple]) -> Result<(), AuthorizationFailure> {
            unimplemented!()
        }
        async fn delete_all_tuples_for(
            &self,
            resource_type: ResourceType,
            id: Uuid,
        ) -> Result<(), AuthorizationFailure> {
            self.0.lock().expect("lock").push((resource_type, id));
            Ok(())
        }
    }

    #[test]
    fn payloads_are_the_model_type_and_id() {
        let id = Uuid::new_v4();
        assert_eq!(
            DeleteTuplesJobHandler::payload(Resource::TodoList(id)),
            serde_json::json!({"type": "todo_list", "id": id}),
        );
        assert_eq!(
            DeleteTuplesJobHandler::payload(Resource::Todo {
                id,
                list_id: Uuid::new_v4()
            }),
            serde_json::json!({"type": "todo", "id": id}),
        );
    }

    #[tokio::test]
    async fn a_job_deletes_the_tuples_of_its_payloads_type_and_id() {
        let id = Uuid::new_v4();
        let recording = Arc::new(Recording::default());
        let payload = DeleteTuplesJobHandler::payload(Resource::Todo {
            id,
            list_id: Uuid::new_v4(),
        });

        DeleteTuplesJobHandler::new(recording.clone())
            .handle(payload)
            .await
            .expect("handled");
        assert_eq!(*recording.0.lock().expect("lock"), [(ResourceType::Todo, id)]);
    }

    #[tokio::test]
    async fn a_type_the_model_does_not_have_fails_the_job() {
        let recording = Arc::new(Recording::default());
        let payload = serde_json::json!({"type": "widget", "id": Uuid::new_v4()});

        assert!(
            DeleteTuplesJobHandler::new(recording.clone())
                .handle(payload)
                .await
                .is_err()
        );
        assert!(recording.0.lock().expect("lock").is_empty());
    }
}
