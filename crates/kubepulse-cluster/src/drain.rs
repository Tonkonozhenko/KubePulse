//! Draining a node: cordon it, evict its pods, and wait for them to go. The
//! cluster applies disruption budgets to every eviction.

use std::{collections::HashSet, time::Duration};

use futures::{StreamExt as _, stream};
use k8s_openapi::api::core::v1::Pod;
use kube::{
    Api, Client,
    api::{DeleteParams, EvictParams, ListParams, Preconditions},
};
use tokio::{sync::watch, time};
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::{
    objects::{ObjectError, ObjectTarget, object_error},
    resource_watch::SessionHandle,
};

/// How often refused evictions are tried again and remaining pods are counted.
const TICK: Duration = Duration::from_secs(2);
const MAX_CONCURRENT_EVICTIONS: usize = 8;
/// Marks a pod that a node runs from a file, which cannot be evicted.
const STATIC_POD: &str = "kubernetes.io/config.mirror";

/// What a drain may lose. Everything is refused unless allowed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DrainOptions {
    /// Evict pods that no controller will recreate.
    pub unmanaged: bool,
    /// Evict pods whose `emptyDir` volumes hold data.
    pub local_data: bool,
}

/// The pods that would be lost, and may not be.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Refusal {
    pub unmanaged: Vec<String>,
    pub local_data: Vec<String>,
    /// Whether the node was cordoned before these pods were found.
    pub cordoned: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DrainError {
    Refused(Refusal),
    /// Pods the cluster would not evict, while the others are gone.
    Evictions(Vec<(String, ObjectError)>),
    Object(ObjectError),
}

impl From<ObjectError> for DrainError {
    fn from(error: ObjectError) -> Self {
        Self::Object(error)
    }
}

/// A pod whose eviction the cluster refuses for now, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockedPod {
    pub pod: String,
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DrainStatus {
    pub gone: usize,
    pub total: usize,
    pub blocked: Vec<BlockedPod>,
    /// Set once, when the drain ends.
    pub result: Option<Result<(), DrainError>>,
}

/// A running drain. Dropping it stops further evictions.
pub struct DrainStream {
    status: watch::Receiver<DrainStatus>,
    _stop: Option<DropGuard>,
}

impl DrainStream {
    /// Closes without a result if the session ends first.
    pub fn subscribe(&self) -> watch::Receiver<DrainStatus> {
        self.status.clone()
    }
}

pub fn drain_channel() -> (watch::Sender<DrainStatus>, DrainStream) {
    let (sender, status) = watch::channel(DrainStatus::default());
    let stream = DrainStream {
        status,
        _stop: None,
    };
    (sender, stream)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PlannedPod {
    namespace: String,
    name: String,
    uid: String,
    deleting: bool,
}

impl PlannedPod {
    fn label(&self) -> String {
        format!("{}/{}", self.namespace, self.name)
    }
}

/// The pods to evict. Static pods and those of a DaemonSet stay, because
/// evicting them would not keep them off the node.
fn plan(pods: Vec<Pod>, options: DrainOptions) -> Result<Vec<PlannedPod>, Refusal> {
    let mut planned = Vec::new();
    let mut refusal = Refusal::default();
    for pod in pods {
        let metadata = pod.metadata;
        let is_static = metadata
            .annotations
            .is_some_and(|annotations| annotations.contains_key(STATIC_POD));
        let controller = metadata
            .owner_references
            .into_iter()
            .flatten()
            .find(|owner| owner.controller == Some(true));
        if is_static
            || controller
                .as_ref()
                .is_some_and(|owner| owner.kind == "DaemonSet")
        {
            continue;
        }
        let entry = PlannedPod {
            namespace: metadata.namespace.unwrap_or_default(),
            name: metadata.name.unwrap_or_default(),
            uid: metadata.uid.unwrap_or_default(),
            deleting: metadata.deletion_timestamp.is_some(),
        };
        let phase = pod.status.and_then(|status| status.phase);
        let finished = matches!(phase.as_deref(), Some("Succeeded" | "Failed"));
        // Nothing is lost by evicting a finished pod, or by waiting for one
        // that is going anyway.
        if !finished && !entry.deleting {
            if controller.is_none() && !options.unmanaged {
                refusal.unmanaged.push(entry.label());
            }
            let has_data = pod
                .spec
                .and_then(|spec| spec.volumes)
                .is_some_and(|volumes| volumes.iter().any(|volume| volume.empty_dir.is_some()));
            if has_data && !options.local_data {
                refusal.local_data.push(entry.label());
            }
        }
        planned.push(entry);
    }
    if refusal == Refusal::default() {
        Ok(planned)
    } else {
        Err(refusal)
    }
}

async fn pods_on(client: &Client, node: &str) -> Result<Vec<Pod>, ObjectError> {
    let params = ListParams::default().fields(&format!("spec.nodeName={node}"));
    let list = Api::<Pod>::all(client.clone())
        .list(&params)
        .await
        .map_err(object_error)?;
    Ok(list.items)
}

enum Eviction {
    Accepted,
    /// The pod is gone, or another one has its name.
    Gone,
    Blocked(String),
    Failed(ObjectError),
}

async fn evict(client: Client, pod: &PlannedPod) -> Eviction {
    let params = EvictParams {
        delete_options: Some(DeleteParams {
            preconditions: Some(Preconditions {
                uid: Some(pod.uid.clone()),
                resource_version: None,
            }),
            ..DeleteParams::default()
        }),
        ..EvictParams::default()
    };
    match Api::<Pod>::namespaced(client, &pod.namespace)
        .evict(&pod.name, &params)
        .await
    {
        Ok(_) => Eviction::Accepted,
        Err(kube::Error::Api(status)) if status.code == 429 => Eviction::Blocked(status.message),
        Err(kube::Error::Api(status)) if matches!(status.code, 404 | 409) => Eviction::Gone,
        Err(error) => Eviction::Failed(object_error(error)),
    }
}

async fn evict_all(
    client: &Client,
    node: &str,
    planned: Vec<PlannedPod>,
    status: &watch::Sender<DrainStatus>,
) -> Result<(), DrainError> {
    let total = planned.len();
    status.send_modify(|status| status.total = total);
    let mut accepted: HashSet<String> = planned
        .iter()
        .filter(|pod| pod.deleting)
        .map(|pod| pod.uid.clone())
        .collect();
    let mut remaining = planned;
    let mut failed: Vec<(String, ObjectError)> = Vec::new();
    loop {
        let replies: Vec<_> = stream::iter(remaining.iter().cloned())
            .filter(|pod| std::future::ready(!accepted.contains(&pod.uid)))
            .map(|pod| async {
                let reply = evict(client.clone(), &pod).await;
                (pod, reply)
            })
            .buffer_unordered(MAX_CONCURRENT_EVICTIONS)
            .collect()
            .await;
        let mut blocked = Vec::new();
        for (pod, reply) in replies {
            match reply {
                Eviction::Accepted => {
                    accepted.insert(pod.uid);
                }
                Eviction::Gone => {}
                Eviction::Blocked(reason) => blocked.push(BlockedPod {
                    pod: pod.label(),
                    reason,
                }),
                Eviction::Failed(error) => {
                    remaining.retain(|other| other.uid != pod.uid);
                    failed.push((pod.label(), error));
                }
            }
        }
        blocked.sort_by(|a, b| a.pod.cmp(&b.pod));

        let present: HashSet<String> = pods_on(client, node)
            .await?
            .into_iter()
            .filter_map(|pod| pod.metadata.uid)
            .collect();
        remaining.retain(|pod| present.contains(&pod.uid));
        status.send_modify(|status| {
            status.gone = total - remaining.len() - failed.len();
            status.blocked = blocked;
        });
        if remaining.is_empty() {
            break;
        }
        time::sleep(TICK).await;
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(DrainError::Evictions(failed))
    }
}

impl SessionHandle {
    /// Drains the node until it is done, the stream is dropped, or the session
    /// ends. It counts as the session's active work under `label`.
    pub fn drain_node(
        &self,
        target: ObjectTarget,
        options: DrainOptions,
        label: &str,
    ) -> DrainStream {
        let (status, mut stream) = drain_channel();
        let stop = CancellationToken::new();
        stream._stop = Some(stop.clone().drop_guard());
        let work = self.track_work(label);
        let session = self.clone();
        self.spawn_stream(stop, async move |client| {
            let _work = work;
            let result = session.drain(&client, &target, options, &status).await;
            status.send_modify(|status| status.result = Some(result));
        });
        stream
    }

    async fn drain(
        &self,
        client: &Client,
        target: &ObjectTarget,
        options: DrainOptions,
        status: &watch::Sender<DrainStatus>,
    ) -> Result<(), DrainError> {
        plan(pods_on(client, &target.name).await?, options).map_err(DrainError::Refused)?;
        self.set_unschedulable(target, true).await?;
        // More pods can have arrived before the node was cordoned.
        let planned = plan(pods_on(client, &target.name).await?, options).map_err(|refusal| {
            DrainError::Refused(Refusal {
                cordoned: true,
                ..refusal
            })
        })?;
        evict_all(client, &target.name, planned, status).await
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn pod(name: &str, owner: Option<&str>, spec: Value) -> Value {
        let owners = owner.map(|kind| {
            json!([{"apiVersion": "apps/v1", "kind": kind, "name": "o", "uid": "o", "controller": true}])
        });
        json!({
            "metadata": {"namespace": "ns", "name": name, "uid": name, "ownerReferences": owners},
            "spec": spec,
            "status": {"phase": "Running"},
        })
    }

    fn planned(pod: &Value, unmanaged: bool, local_data: bool) -> Result<usize, Refusal> {
        let pod = serde_json::from_value(pod.clone()).unwrap();
        let options = DrainOptions {
            unmanaged,
            local_data,
        };
        plan(vec![pod], options).map(|planned| planned.len())
    }

    fn plain() -> Value {
        json!({"containers": []})
    }

    fn with_data() -> Value {
        json!({"containers": [], "volumes": [{"name": "tmp", "emptyDir": {}}]})
    }

    #[test]
    fn managed_pods_are_evicted_and_a_daemon_sets_stay() {
        let managed = pod("web", Some("ReplicaSet"), plain());
        assert_eq!(planned(&managed, false, false), Ok(1));
        // Its data would be lost, but it stays.
        let daemon = pod("agent", Some("DaemonSet"), with_data());
        assert_eq!(planned(&daemon, false, false), Ok(0));
    }

    #[test]
    fn static_pods_stay() {
        let mut pod = pod("etcd", None, with_data());
        pod["metadata"]["annotations"] = json!({STATIC_POD: "hash"});
        assert_eq!(planned(&pod, false, false), Ok(0));
    }

    #[test]
    fn a_pod_without_a_controller_needs_permission() {
        let pod = pod("alone", None, plain());
        let refusal = Refusal {
            unmanaged: vec!["ns/alone".into()],
            ..Refusal::default()
        };
        assert_eq!(planned(&pod, false, true), Err(refusal));
        assert_eq!(planned(&pod, true, false), Ok(1));
    }

    #[test]
    fn a_pod_with_temporary_data_needs_permission() {
        let pod = pod("cache", Some("ReplicaSet"), with_data());
        let refusal = Refusal {
            local_data: vec!["ns/cache".into()],
            ..Refusal::default()
        };
        assert_eq!(planned(&pod, true, false), Err(refusal));
        assert_eq!(planned(&pod, false, true), Ok(1));
    }

    #[test]
    fn finished_pods_and_pods_being_deleted_need_no_permission() {
        let mut finished = pod("done", None, with_data());
        finished["status"]["phase"] = json!("Succeeded");
        assert_eq!(planned(&finished, false, false), Ok(1));

        let mut deleting = pod("going", None, with_data());
        deleting["metadata"]["deletionTimestamp"] = json!("2026-01-01T00:00:00Z");
        assert_eq!(planned(&deleting, false, false), Ok(1));
    }
}
