//! Single-object requests: opening, listing, changing, deleting, restarting,
//! running, cordoning, and related events.

use k8s_openapi::{
    api::{
        authorization::v1::{
            ResourceAttributes, SelfSubjectAccessReview, SelfSubjectAccessReviewSpec,
        },
        core::v1::Event,
    },
    jiff::Timestamp,
};
use kube::{
    Api, Client,
    api::{DeleteParams, DynamicObject, ListParams, PostParams},
};
use serde_json::{Value, json};

use crate::{
    resource_watch::{SessionHandle, api_resource},
    session::ResourceKind,
};

#[derive(Clone, Debug)]
pub struct ObjectTarget {
    pub kind: ResourceKind,
    pub namespace: Option<String>,
    pub name: String,
}

/// Two targets are equal if they name the same object. A kind's columns can
/// arrive after a target is made, and do not change which object it is.
impl PartialEq for ObjectTarget {
    fn eq(&self, other: &Self) -> bool {
        self.kind.group == other.kind.group
            && self.kind.version == other.kind.version
            && self.kind.plural == other.kind.plural
            && self.namespace == other.namespace
            && self.name == other.name
    }
}

impl Eq for ObjectTarget {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObjectError {
    Denied(String),
    /// The object changed after it was read, so the server refused the write.
    Conflict(String),
    NotFound(String),
    Failed(String),
    NotConnected,
}

impl std::fmt::Display for ObjectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Denied(message)
            | Self::Conflict(message)
            | Self::NotFound(message)
            | Self::Failed(message) => f.write_str(message),
            Self::NotConnected => f.write_str("the cluster is not connected"),
        }
    }
}

impl std::error::Error for ObjectError {}

pub(crate) fn object_error(error: kube::Error) -> ObjectError {
    match error {
        kube::Error::Api(status) if status.code == 403 => ObjectError::Denied(status.message),
        kube::Error::Api(status) if status.code == 404 => ObjectError::NotFound(status.message),
        kube::Error::Api(status) if status.code == 409 => ObjectError::Conflict(status.message),
        kube::Error::Api(status) => ObjectError::Failed(status.message),
        _ => ObjectError::Failed("the request failed".to_owned()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventRecord {
    pub kind: String,
    pub reason: String,
    pub message: String,
    pub count: i32,
    pub last_seen: Option<String>,
}

/// Whether a write takes effect or only runs the server's validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteMode {
    DryRun,
    Apply,
}

impl WriteMode {
    fn params(self) -> PostParams {
        PostParams {
            dry_run: self == Self::DryRun,
            field_manager: Some("kubepulse".to_owned()),
        }
    }
}

/// Whether the user's account may change an object, and if not, why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateAccess {
    pub allowed: bool,
    pub reason: Option<String>,
}

/// The pod template annotation the cluster's own tooling sets to restart a
/// workload.
const RESTARTED_AT: &str = "kubectl.kubernetes.io/restartedAt";
/// The annotation that marks a Job as started by hand from its CronJob.
const INSTANTIATE: &str = "cronjob.kubernetes.io/instantiate";
const UPDATE_ATTEMPTS: usize = 3;

/// Records `time` on the pod template, so the controller rolls out new pods.
pub fn stamp_restart(object: &mut Value, time: Timestamp) {
    object["spec"]["template"]["metadata"]["annotations"][RESTARTED_AT] =
        time.strftime("%Y-%m-%dT%H:%M:%SZ").to_string().into();
}

/// Returns whether the node changed.
fn mark_unschedulable(node: &mut Value, unschedulable: bool) -> bool {
    if (node["spec"]["unschedulable"] == true) == unschedulable {
        return false;
    }
    if unschedulable {
        node["spec"]["unschedulable"] = true.into();
    } else if let Some(spec) = node["spec"].as_object_mut() {
        spec.remove("unschedulable");
    }
    true
}

/// A Job copied from the CronJob's job template, owned by the CronJob. The
/// server completes its name.
pub fn job_from_cronjob(cronjob: &Value) -> Value {
    let metadata = &cronjob["metadata"];
    let template = &cronjob["spec"]["jobTemplate"];
    let mut annotations = template["metadata"]["annotations"].clone();
    annotations[INSTANTIATE] = "manual".into();
    let mut labels = template["metadata"]["labels"].clone();
    if labels.is_null() {
        labels = json!({});
    }
    json!({
        "apiVersion": "batch/v1",
        "kind": "Job",
        "metadata": {
            "generateName": format!("{}-manual-", metadata["name"].as_str().unwrap_or_default()),
            "namespace": metadata["namespace"],
            "labels": labels,
            "annotations": annotations,
            "ownerReferences": [{
                "apiVersion": cronjob["apiVersion"],
                "kind": cronjob["kind"],
                "name": metadata["name"],
                "uid": metadata["uid"],
                "controller": true,
                "blockOwnerDeletion": true,
            }],
        },
        "spec": template["spec"],
    })
}

fn job_kind() -> ResourceKind {
    ResourceKind {
        group: "batch".to_owned(),
        version: "v1".to_owned(),
        kind: "Job".to_owned(),
        plural: "jobs".to_owned(),
        namespaced: true,
        verbs: Vec::new(),
        printer_columns: Vec::new(),
    }
}

fn write_body(object: Value) -> Result<DynamicObject, ObjectError> {
    serde_json::from_value(object).map_err(|error| ObjectError::Failed(error.to_string()))
}

fn api(client: Client, kind: &ResourceKind, namespace: Option<&str>) -> Api<DynamicObject> {
    let resource = api_resource(kind);
    match namespace {
        Some(namespace) if kind.namespaced => Api::namespaced_with(client, namespace, &resource),
        _ => Api::all_with(client, &resource),
    }
}

fn to_value(object: DynamicObject) -> Value {
    let metadata = serde_json::to_value(&object.metadata).expect("object metadata serializes");
    let mut data = object.data;
    if let Some(fields) = data.as_object_mut() {
        fields.insert("metadata".to_owned(), metadata);
        if let Some(types) = object.types {
            fields.insert("apiVersion".to_owned(), types.api_version.into());
            fields.insert("kind".to_owned(), types.kind.into());
        }
    }
    data
}

impl SessionHandle {
    async fn connected(&self) -> Result<Client, ObjectError> {
        self.client().await.ok_or(ObjectError::NotConnected)
    }

    /// The whole object, with `managedFields` included.
    pub async fn get_object(&self, target: &ObjectTarget) -> Result<Value, ObjectError> {
        let client = self.connected().await?;
        let api = api(client, &target.kind, target.namespace.as_deref());
        api.get(&target.name)
            .await
            .map(to_value)
            .map_err(object_error)
    }

    pub async fn list_objects(
        &self,
        kind: &ResourceKind,
        namespace: Option<&str>,
        labels: Option<&str>,
    ) -> Result<Vec<Value>, ObjectError> {
        let client = self.connected().await?;
        let mut params = ListParams::default();
        if let Some(labels) = labels {
            params = params.labels(labels);
        }
        let list = api(client, kind, namespace)
            .list(&params)
            .await
            .map_err(object_error)?;
        Ok(list.items.into_iter().map(to_value).collect())
    }

    /// Writes the whole object. The `resourceVersion` it carries makes the
    /// server refuse the write if the object has changed since.
    pub async fn replace_object(
        &self,
        target: &ObjectTarget,
        object: Value,
        mode: WriteMode,
    ) -> Result<Value, ObjectError> {
        let client = self.connected().await?;
        let api = api(client, &target.kind, target.namespace.as_deref());
        api.replace(&target.name, &mode.params(), &write_body(object)?)
            .await
            .map(to_value)
            .map_err(object_error)
    }

    pub async fn create_object(
        &self,
        target: &ObjectTarget,
        object: Value,
        mode: WriteMode,
    ) -> Result<Value, ObjectError> {
        let client = self.connected().await?;
        let api = api(client, &target.kind, target.namespace.as_deref());
        api.create(&mode.params(), &write_body(object)?)
            .await
            .map(to_value)
            .map_err(object_error)
    }

    pub async fn update_access(&self, target: &ObjectTarget) -> Result<UpdateAccess, ObjectError> {
        let client = self.connected().await?;
        let review = SelfSubjectAccessReview {
            spec: SelfSubjectAccessReviewSpec {
                resource_attributes: Some(ResourceAttributes {
                    group: Some(target.kind.group.clone()),
                    name: Some(target.name.clone()),
                    namespace: target.namespace.clone(),
                    resource: Some(target.kind.plural.clone()),
                    verb: Some("update".to_owned()),
                    ..ResourceAttributes::default()
                }),
                ..SelfSubjectAccessReviewSpec::default()
            },
            ..SelfSubjectAccessReview::default()
        };
        let reviewed = Api::<SelfSubjectAccessReview>::all(client)
            .create(&PostParams::default(), &review)
            .await
            .map_err(object_error)?;
        let status = reviewed.status.unwrap_or_default();
        Ok(UpdateAccess {
            allowed: status.allowed,
            reason: status.reason.filter(|reason| !reason.is_empty()),
        })
    }

    pub async fn delete_object(&self, target: &ObjectTarget) -> Result<(), ObjectError> {
        let client = self.connected().await?;
        let api = api(client, &target.kind, target.namespace.as_deref());
        api.delete(&target.name, &DeleteParams::default())
            .await
            .map_err(object_error)?;
        Ok(())
    }

    /// Edits the newest version of the object, and writes nothing if `edit`
    /// returns false. Each attempt makes only that edit, so retrying after a
    /// conflict never overwrites someone else's change.
    async fn update_object(
        &self,
        target: &ObjectTarget,
        edit: impl Fn(&mut Value) -> bool,
    ) -> Result<(), ObjectError> {
        let mut attempt = 1;
        loop {
            let mut object = self.get_object(target).await?;
            if !edit(&mut object) {
                return Ok(());
            }
            match self.replace_object(target, object, WriteMode::Apply).await {
                Err(ObjectError::Conflict(_)) if attempt < UPDATE_ATTEMPTS => attempt += 1,
                result => return result.map(drop),
            }
        }
    }

    /// Records the restart time on the object's pod template.
    pub async fn restart_object(&self, target: &ObjectTarget) -> Result<(), ObjectError> {
        self.update_object(target, |object| {
            stamp_restart(object, Timestamp::now());
            true
        })
        .await
    }

    /// Cordons or uncordons a node.
    pub async fn set_unschedulable(
        &self,
        target: &ObjectTarget,
        unschedulable: bool,
    ) -> Result<(), ObjectError> {
        self.update_object(target, |node| mark_unschedulable(node, unschedulable))
            .await
    }

    /// Creates a Job from the CronJob's template and returns the Job's name.
    pub async fn run_cronjob(&self, target: &ObjectTarget) -> Result<String, ObjectError> {
        let cronjob = self.get_object(target).await?;
        let job = ObjectTarget {
            kind: job_kind(),
            namespace: target.namespace.clone(),
            name: String::new(),
        };
        let created = self
            .create_object(&job, job_from_cronjob(&cronjob), WriteMode::Apply)
            .await?;
        Ok(created["metadata"]["name"]
            .as_str()
            .unwrap_or_default()
            .to_owned())
    }

    /// Events about the object with this UID, newest first.
    pub async fn events_for(
        &self,
        namespace: Option<&str>,
        uid: &str,
    ) -> Result<Vec<EventRecord>, ObjectError> {
        let client = self.connected().await?;
        let api: Api<Event> = match namespace {
            Some(namespace) => Api::namespaced(client, namespace),
            None => Api::all(client),
        };
        let params = ListParams::default().fields(&format!("involvedObject.uid={uid}"));
        let list = api.list(&params).await.map_err(object_error)?;
        let mut records: Vec<EventRecord> = list
            .items
            .into_iter()
            .map(|event| EventRecord {
                kind: event.type_.unwrap_or_default(),
                reason: event.reason.unwrap_or_default(),
                message: event.message.unwrap_or_default(),
                count: event.count.unwrap_or(1),
                last_seen: event.last_timestamp.map(|time| time.0.to_string()),
            })
            .collect();
        records.sort_by(|a, b| b.last_seen.cmp(&a.last_seen));
        Ok(records)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn time(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn deployment() -> Value {
        json!({
            "apiVersion": "apps/v1",
            "kind": "Deployment",
            "metadata": {"name": "web", "resourceVersion": "5"},
            "spec": {
                "replicas": 2,
                "template": {
                    "metadata": {"labels": {"app": "web"}},
                    "spec": {"containers": [{"name": "web", "image": "web:1"}]},
                },
            },
        })
    }

    #[test]
    fn a_restart_adds_the_annotation_to_a_template_without_annotations() {
        let mut object = deployment();
        stamp_restart(&mut object, time("2026-11-09T10:20:30.123Z"));

        let annotations = &object["spec"]["template"]["metadata"]["annotations"];
        assert_eq!(annotations[RESTARTED_AT], "2026-11-09T10:20:30Z");
    }

    #[test]
    fn a_later_restart_replaces_the_earlier_time() {
        let mut object = deployment();
        stamp_restart(&mut object, time("2026-11-09T10:00:00Z"));
        stamp_restart(&mut object, time("2026-11-09T11:00:00Z"));

        let annotations = &object["spec"]["template"]["metadata"]["annotations"];
        assert_eq!(annotations, &json!({RESTARTED_AT: "2026-11-09T11:00:00Z"}));
    }

    #[test]
    fn a_restart_changes_nothing_else() {
        let mut object = deployment();
        object["spec"]["template"]["metadata"]["annotations"] = json!({"team": "a"});
        let mut expected = object.clone();
        stamp_restart(&mut object, time("2026-11-09T10:00:00Z"));

        expected["spec"]["template"]["metadata"]["annotations"][RESTARTED_AT] =
            "2026-11-09T10:00:00Z".into();
        assert_eq!(object, expected);
    }

    fn cronjob() -> Value {
        json!({
            "apiVersion": "batch/v1",
            "kind": "CronJob",
            "metadata": {"name": "backup", "namespace": "ops", "uid": "u-1"},
            "spec": {
                "schedule": "0 * * * *",
                "suspend": true,
                "jobTemplate": {
                    "metadata": {
                        "labels": {"team": "ops"},
                        "annotations": {"note": "nightly"},
                    },
                    "spec": {"backoffLimit": 1, "template": {"spec": {"restartPolicy": "Never"}}},
                },
            },
        })
    }

    #[test]
    fn a_manual_job_copies_the_template() {
        let job = job_from_cronjob(&cronjob());

        assert_eq!(job["apiVersion"], "batch/v1");
        assert_eq!(job["kind"], "Job");
        assert_eq!(job["metadata"]["generateName"], "backup-manual-");
        assert_eq!(job["metadata"]["namespace"], "ops");
        assert_eq!(job["metadata"]["labels"], json!({"team": "ops"}));
        assert_eq!(
            job["metadata"]["annotations"],
            json!({"note": "nightly", INSTANTIATE: "manual"})
        );
        assert_eq!(job["spec"], cronjob()["spec"]["jobTemplate"]["spec"]);
    }

    #[test]
    fn a_manual_job_is_owned_by_its_cronjob() {
        let job = job_from_cronjob(&cronjob());

        assert_eq!(
            job["metadata"]["ownerReferences"],
            json!([{
                "apiVersion": "batch/v1",
                "kind": "CronJob",
                "name": "backup",
                "uid": "u-1",
                "controller": true,
                "blockOwnerDeletion": true,
            }])
        );
    }

    #[test]
    fn a_template_without_metadata_still_marks_the_job_manual() {
        let mut source = cronjob();
        source["spec"]["jobTemplate"]
            .as_object_mut()
            .unwrap()
            .remove("metadata");

        let job = job_from_cronjob(&source);

        assert_eq!(job["metadata"]["labels"], json!({}));
        assert_eq!(
            job["metadata"]["annotations"],
            json!({INSTANTIATE: "manual"})
        );
        write_body(job).unwrap();
    }
}
