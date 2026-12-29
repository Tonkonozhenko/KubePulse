mod support;

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use kubepulse_cluster::{
    BlockedPod, ConnectionState, DrainError, DrainOptions, DrainStatus, DrainStream, ObjectError,
    ObjectTarget, ResourceKind, SessionHandle, SessionManager, WriteMode, manifest,
};
use serde_json::{Value, json};
use support::*;
use tempfile::TempDir;
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path, query_param, query_param_is_missing},
};

const OBJECT_PATH: &str = "/api/v1/namespaces/default/configmaps/app";

struct Connected {
    handle: SessionHandle,
    sessions: SessionManager,
    _dir: TempDir,
}

async fn connect(server: &MockServer) -> Connected {
    let dir = temp();
    let list = kubeconfig(dir.path(), &[("a", &server.uri(), Auth::None)]);
    let mut sessions = SessionManager::new(list_channel(list), fast_options());
    sessions.connect("a").unwrap();
    let session = sessions.session("a").unwrap();
    wait_until(&mut session.subscribe_state(), |state| {
        *state == ConnectionState::Connected
    })
    .await;
    Connected {
        handle: session.handle(),
        sessions,
        _dir: dir,
    }
}

fn target() -> ObjectTarget {
    ObjectTarget {
        kind: ResourceKind {
            group: String::new(),
            version: "v1".into(),
            kind: "ConfigMap".into(),
            plural: "configmaps".into(),
            namespaced: true,
            verbs: vec!["get".into(), "update".into()],
            printer_columns: vec![],
        },
        namespace: Some("default".into()),
        name: "app".into(),
    }
}

fn live(version: &str, value: &str) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "ConfigMap",
        "metadata": {"name": "app", "namespace": "default", "resourceVersion": version},
        "data": {"key": value},
    })
}

fn reply(object: &Value) -> ResponseTemplate {
    json(&object.to_string())
}

fn status(code: u16, reason: &str, message: &str) -> ResponseTemplate {
    let body = json!({
        "kind": "Status",
        "apiVersion": "v1",
        "status": "Failure",
        "reason": reason,
        "message": message,
        "code": code,
    });
    ResponseTemplate::new(code).set_body_raw(body.to_string(), "application/json")
}

async fn writes(server: &MockServer) -> Vec<Request> {
    let requests = server.received_requests().await.unwrap_or_default();
    requests
        .into_iter()
        .filter(|request| request.method.as_str() == "PUT")
        .collect()
}

#[tokio::test]
async fn a_read_object_keeps_its_api_version_and_kind() {
    let server = api_server().await;
    get(OBJECT_PATH, reply(&live("1", "old")))
        .mount(&server)
        .await;
    let connected = connect(&server).await;

    let object = connected.handle.get_object(&target()).await.unwrap();

    assert_eq!(object["apiVersion"], "v1");
    assert_eq!(object["kind"], "ConfigMap");
}

#[tokio::test]
async fn a_dry_run_asks_the_server_not_to_persist_and_returns_its_mutations() {
    let server = api_server().await;
    let mut mutated = live("1", "submitted");
    mutated["metadata"]["labels"] = json!({"injected-by": "admission"});
    Mock::given(method("PUT"))
        .and(path(OBJECT_PATH))
        .and(query_param("dryRun", "All"))
        .respond_with(reply(&mutated))
        .mount(&server)
        .await;
    let connected = connect(&server).await;

    let result = connected
        .handle
        .replace_object(&target(), live("1", "submitted"), WriteMode::DryRun)
        .await
        .unwrap();

    assert_eq!(result["metadata"]["labels"]["injected-by"], "admission");
    let diff = manifest::patch(
        &manifest::to_yaml(&manifest::strip(&live("1", "submitted"))),
        &manifest::to_yaml(&manifest::strip(&result)),
    );
    assert!(diff.contains("+  labels:"), "{diff}");
}

#[tokio::test]
async fn applying_sends_the_opened_resource_version_without_a_dry_run() {
    let server = api_server().await;
    Mock::given(method("PUT"))
        .and(path(OBJECT_PATH))
        .and(query_param_is_missing("dryRun"))
        .respond_with(reply(&live("2", "new")))
        .mount(&server)
        .await;
    let connected = connect(&server).await;

    let edited = manifest::restore(manifest::strip(&live("7", "new")), &live("7", "old"));
    connected
        .handle
        .replace_object(&target(), edited, WriteMode::Apply)
        .await
        .unwrap();

    let sent: Value = writes(&server).await[0].body_json().unwrap();
    assert_eq!(sent["metadata"]["resourceVersion"], "7");
    assert_eq!(sent["data"]["key"], "new");
}

#[tokio::test]
async fn a_stale_write_is_a_conflict_and_changes_nothing() {
    let server = api_server().await;
    Mock::given(method("PUT"))
        .and(path(OBJECT_PATH))
        .respond_with(status(409, "Conflict", "the object has been modified"))
        .mount(&server)
        .await;
    let connected = connect(&server).await;

    let result = connected
        .handle
        .replace_object(&target(), live("1", "mine"), WriteMode::Apply)
        .await;

    assert_eq!(
        result,
        Err(ObjectError::Conflict("the object has been modified".into()))
    );
}

#[tokio::test]
async fn a_rejected_dry_run_returns_the_servers_message() {
    let server = api_server().await;
    Mock::given(method("PUT"))
        .and(path(OBJECT_PATH))
        .respond_with(status(422, "Invalid", "spec.replicas: must be positive"))
        .mount(&server)
        .await;
    let connected = connect(&server).await;

    let result = connected
        .handle
        .replace_object(&target(), live("1", "mine"), WriteMode::DryRun)
        .await;

    assert_eq!(
        result,
        Err(ObjectError::Failed(
            "spec.replicas: must be positive".into()
        ))
    );
}

#[tokio::test]
async fn the_access_review_reports_a_denial_and_its_reason() {
    let server = api_server().await;
    let review = json!({
        "apiVersion": "authorization.k8s.io/v1",
        "kind": "SelfSubjectAccessReview",
        "spec": {},
        "status": {"allowed": false, "reason": "no rule allows update"},
    });
    Mock::given(method("POST"))
        .and(path(
            "/apis/authorization.k8s.io/v1/selfsubjectaccessreviews",
        ))
        .respond_with(reply(&review))
        .mount(&server)
        .await;
    let connected = connect(&server).await;

    let access = connected.handle.update_access(&target()).await.unwrap();

    assert!(!access.allowed);
    assert_eq!(access.reason.as_deref(), Some("no rule allows update"));
}

const DEPLOYMENT_PATH: &str = "/apis/apps/v1/namespaces/default/deployments/web";

fn workload(kind: &str, plural: &str, group: &str, name: &str) -> ObjectTarget {
    ObjectTarget {
        kind: ResourceKind {
            group: group.into(),
            version: "v1".into(),
            kind: kind.into(),
            plural: plural.into(),
            namespaced: true,
            verbs: vec![],
            printer_columns: vec![],
        },
        namespace: Some("default".into()),
        name: name.into(),
    }
}

fn deployment(version: &str, image: &str) -> Value {
    json!({
        "apiVersion": "apps/v1",
        "kind": "Deployment",
        "metadata": {"name": "web", "namespace": "default", "resourceVersion": version},
        "spec": {"template": {"spec": {"containers": [{"name": "web", "image": image}]}}},
    })
}

const RESTARTED_AT: &str = "kubectl.kubernetes.io/restartedAt";

#[tokio::test]
async fn a_restart_retries_a_conflict_on_the_newer_object() {
    let server = api_server().await;
    get(DEPLOYMENT_PATH, reply(&deployment("1", "web:1")))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    get(DEPLOYMENT_PATH, reply(&deployment("2", "web:theirs")))
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path(DEPLOYMENT_PATH))
        .respond_with(status(409, "Conflict", "the object has been modified"))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path(DEPLOYMENT_PATH))
        .respond_with(reply(&deployment("3", "web:theirs")))
        .mount(&server)
        .await;
    let connected = connect(&server).await;

    let target = workload("Deployment", "deployments", "apps", "web");
    connected.handle.restart_object(&target).await.unwrap();

    let sent = writes(&server).await;
    assert_eq!(sent.len(), 2);
    let last: Value = sent[1].body_json().unwrap();
    assert_eq!(last["metadata"]["resourceVersion"], "2");
    let template = &last["spec"]["template"];
    assert_eq!(template["spec"]["containers"][0]["image"], "web:theirs");
    assert!(template["metadata"]["annotations"][RESTARTED_AT].is_string());
}

#[tokio::test]
async fn a_restart_gives_up_after_three_conflicts() {
    let server = api_server().await;
    get(DEPLOYMENT_PATH, reply(&deployment("1", "web:1")))
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path(DEPLOYMENT_PATH))
        .respond_with(status(409, "Conflict", "the object has been modified"))
        .mount(&server)
        .await;
    let connected = connect(&server).await;

    let target = workload("Deployment", "deployments", "apps", "web");
    let result = connected.handle.restart_object(&target).await;

    assert_eq!(
        result,
        Err(ObjectError::Conflict("the object has been modified".into()))
    );
    assert_eq!(writes(&server).await.len(), 3);
}

#[tokio::test]
async fn running_a_cronjob_creates_an_owned_job_and_returns_its_name() {
    let server = api_server().await;
    let cronjob = json!({
        "apiVersion": "batch/v1",
        "kind": "CronJob",
        "metadata": {"name": "backup", "namespace": "default", "uid": "u-1"},
        "spec": {
            "schedule": "0 * * * *",
            "jobTemplate": {"spec": {"template": {"spec": {"restartPolicy": "Never"}}}},
        },
    });
    get(
        "/apis/batch/v1/namespaces/default/cronjobs/backup",
        reply(&cronjob),
    )
    .mount(&server)
    .await;
    let created = json!({
        "apiVersion": "batch/v1",
        "kind": "Job",
        "metadata": {"name": "backup-manual-x7k2q", "namespace": "default"},
    });
    Mock::given(method("POST"))
        .and(path("/apis/batch/v1/namespaces/default/jobs"))
        .respond_with(reply(&created))
        .mount(&server)
        .await;
    let connected = connect(&server).await;

    let target = workload("CronJob", "cronjobs", "batch", "backup");
    let name = connected.handle.run_cronjob(&target).await.unwrap();

    assert_eq!(name, "backup-manual-x7k2q");
    let requests = server.received_requests().await.unwrap();
    let post = requests
        .iter()
        .find(|request| request.method.as_str() == "POST")
        .expect("a create request");
    let sent: Value = post.body_json().unwrap();
    assert_eq!(sent["metadata"]["generateName"], "backup-manual-");
    assert_eq!(sent["metadata"]["ownerReferences"][0]["uid"], "u-1");
    assert_eq!(sent["metadata"]["ownerReferences"][0]["controller"], true);
}

#[tokio::test]
async fn a_busy_server_is_asked_again() {
    let server = api_server().await;
    get(OBJECT_PATH, status(503, "ServiceUnavailable", "busy"))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    get(OBJECT_PATH, reply(&live("1", "a")))
        .mount(&server)
        .await;
    let connected = connect(&server).await;

    assert!(connected.handle.get_object(&target()).await.is_ok());
}

// Nodes

const NODE_PATH: &str = "/api/v1/nodes/n1";

fn node_target() -> ObjectTarget {
    let mut target = workload("Node", "nodes", "", "n1");
    target.kind.namespaced = false;
    target.namespace = None;
    target
}

fn node(version: &str, spec: Value) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "Node",
        "metadata": {"name": "n1", "resourceVersion": version},
        "spec": spec,
    })
}

/// Echoes every write to the node.
async fn mount_node(server: &MockServer, spec: Value) {
    get(NODE_PATH, reply(&node("1", spec))).mount(server).await;
    Mock::given(method("PUT"))
        .and(path(NODE_PATH))
        .respond_with(|request: &Request| reply(&request.body_json().unwrap()))
        .mount(server)
        .await;
}

#[tokio::test]
async fn cordoning_retries_a_conflict_on_the_newer_node() {
    let server = api_server().await;
    get(NODE_PATH, reply(&node("1", json!({}))))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path(NODE_PATH))
        .respond_with(status(409, "Conflict", "the object has been modified"))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    mount_node(&server, json!({"podCIDR": "10.0.0.0/24"})).await;
    let connected = connect(&server).await;

    let handle = &connected.handle;
    handle
        .set_unschedulable(&node_target(), true)
        .await
        .unwrap();

    let sent = writes(&server).await;
    assert_eq!(sent.len(), 2);
    let last: Value = sent[1].body_json().unwrap();
    assert_eq!(
        last["spec"],
        json!({"podCIDR": "10.0.0.0/24", "unschedulable": true})
    );
}

#[tokio::test]
async fn uncordoning_removes_the_mark_and_repeating_it_writes_nothing() {
    let server = api_server().await;
    mount_node(&server, json!({"unschedulable": true})).await;
    let connected = connect(&server).await;
    let handle = &connected.handle;

    handle
        .set_unschedulable(&node_target(), true)
        .await
        .unwrap();
    assert!(writes(&server).await.is_empty(), "it is already cordoned");

    handle
        .set_unschedulable(&node_target(), false)
        .await
        .unwrap();
    let sent = writes(&server).await;
    let written: Value = sent[0].body_json().unwrap();
    assert_eq!(written["spec"], json!({}));
}

fn pod(name: &str, uid: &str, owner: Option<&str>) -> Value {
    let owners = owner.map(|kind| {
        json!([{"apiVersion": "apps/v1", "kind": kind, "name": "o", "uid": "o", "controller": true}])
    });
    json!({
        "metadata": {"name": name, "namespace": "ns", "uid": uid, "ownerReferences": owners},
        "spec": {"containers": []},
        "status": {"phase": "Running"},
    })
}

fn pod_list(pods: &[Value]) -> ResponseTemplate {
    reply(&json!({"kind": "PodList", "apiVersion": "v1", "metadata": {}, "items": pods}))
}

/// Lists `before` for the two plans of a drain, and `after` from then on.
async fn mount_pods(server: &MockServer, before: Vec<Value>, after: Vec<Value>) {
    let lists = AtomicUsize::new(0);
    Mock::given(method("GET"))
        .and(path("/api/v1/pods"))
        .and(query_param("fieldSelector", "spec.nodeName=n1"))
        .respond_with(move |_: &Request| {
            let planning = lists.fetch_add(1, Ordering::SeqCst) < 2;
            pod_list(if planning { &before } else { &after })
        })
        .mount(server)
        .await;
}

fn eviction(name: &str, response: ResponseTemplate) -> Mock {
    Mock::given(method("POST"))
        .and(path(format!("/api/v1/namespaces/ns/pods/{name}/eviction")))
        .respond_with(response)
}

fn evicted() -> ResponseTemplate {
    let body = json!({"kind": "Status", "apiVersion": "v1", "status": "Success"});
    ResponseTemplate::new(201).set_body_raw(body.to_string(), "application/json")
}

fn over_budget() -> ResponseTemplate {
    status(429, "TooManyRequests", "it would violate the budget")
}

async fn evictions(server: &MockServer) -> Vec<Request> {
    let mut sent = server.received_requests().await.unwrap();
    sent.retain(|request| request.url.path().ends_with("/eviction"));
    sent
}

fn drain(connected: &Connected) -> DrainStream {
    connected
        .handle
        .drain_node(node_target(), DrainOptions::default(), "drain")
}

async fn drained_until(
    stream: &DrainStream,
    found: impl FnMut(&DrainStatus) -> bool,
) -> DrainStatus {
    let mut status = stream.subscribe();
    tokio::time::timeout(WAIT, status.wait_for(found))
        .await
        .expect("the drain should get there")
        .expect("the drain should still run")
        .clone()
}

#[tokio::test]
async fn a_refused_drain_changes_nothing() {
    let server = api_server().await;
    mount_node(&server, json!({})).await;
    let pods = vec![pod("alone", "u1", None)];
    mount_pods(&server, pods.clone(), pods).await;
    let connected = connect(&server).await;

    let stream = drain(&connected);
    let status = drained_until(&stream, |status| status.result.is_some()).await;

    let Some(Err(DrainError::Refused(refusal))) = status.result else {
        panic!("{status:?}");
    };
    assert_eq!(refusal.unmanaged, ["ns/alone"]);
    assert!(!refusal.cordoned);
    assert!(writes(&server).await.is_empty());
    assert!(evictions(&server).await.is_empty());
}

#[tokio::test]
async fn a_blocked_eviction_shows_its_reason_and_is_tried_again() {
    let server = api_server().await;
    mount_node(&server, json!({})).await;
    let web = pod("web", "u1", Some("ReplicaSet"));
    let asked = Arc::new(AtomicUsize::new(0));
    let (listed, answered) = (asked.clone(), asked.clone());
    Mock::given(method("GET"))
        .and(path("/api/v1/pods"))
        .respond_with(move |_: &Request| match listed.load(Ordering::SeqCst) {
            0 | 1 => pod_list(std::slice::from_ref(&web)),
            // A StatefulSet can put a pod of the same name back.
            _ => pod_list(&[pod("web", "u2", Some("StatefulSet"))]),
        })
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/namespaces/ns/pods/web/eviction"))
        .respond_with(
            move |_: &Request| match answered.fetch_add(1, Ordering::SeqCst) {
                0 => over_budget(),
                _ => evicted(),
            },
        )
        .mount(&server)
        .await;
    let connected = connect(&server).await;

    let stream = drain(&connected);
    let status = drained_until(&stream, |status| !status.blocked.is_empty()).await;
    assert_eq!(
        status.blocked,
        [BlockedPod {
            pod: "ns/web".into(),
            reason: "it would violate the budget".into(),
        }]
    );
    assert_eq!((status.gone, status.total), (0, 1));

    let status = drained_until(&stream, |status| status.result.is_some()).await;
    assert_eq!(status.result, Some(Ok(())));
    assert_eq!((status.gone, status.total), (1, 1));
    assert_eq!(status.blocked, []);
    let sent = evictions(&server).await;
    assert_eq!(sent.len(), 2);
    let body: Value = sent[0].body_json().unwrap();
    assert_eq!(body["deleteOptions"]["preconditions"]["uid"], "u1");
    let cordon: Value = writes(&server).await[0].body_json().unwrap();
    assert_eq!(cordon["spec"]["unschedulable"], true);
}

#[tokio::test]
async fn a_denied_eviction_fails_only_its_pod() {
    let server = api_server().await;
    mount_node(&server, json!({})).await;
    let kept = pod("kept", "u1", Some("ReplicaSet"));
    let web = pod("web", "u2", Some("ReplicaSet"));
    mount_pods(&server, vec![kept.clone(), web], vec![kept]).await;
    eviction("kept", status(403, "Forbidden", "no"))
        .mount(&server)
        .await;
    eviction("web", evicted()).mount(&server).await;
    let connected = connect(&server).await;

    let stream = drain(&connected);
    let status = drained_until(&stream, |status| status.result.is_some()).await;

    assert_eq!(
        status.result,
        Some(Err(DrainError::Evictions(vec![(
            "ns/kept".into(),
            ObjectError::Denied("no".into())
        )])))
    );
    assert_eq!((status.gone, status.total), (1, 2));
}

/// A drain whose only pod is over its budget, once that shows.
async fn blocked_drain(server: &MockServer) -> (Connected, DrainStream) {
    mount_node(server, json!({})).await;
    let pods = vec![pod("web", "u1", Some("ReplicaSet"))];
    mount_pods(server, pods.clone(), pods).await;
    eviction("web", over_budget()).mount(server).await;
    let connected = connect(server).await;
    let stream = drain(&connected);
    drained_until(&stream, |status| !status.blocked.is_empty()).await;
    (connected, stream)
}

/// Whether evictions still arrive over more than one retry.
async fn still_evicting(server: &MockServer) -> bool {
    let before = evictions(server).await.len();
    tokio::time::sleep(Duration::from_secs(3)).await;
    evictions(server).await.len() > before
}

#[tokio::test]
async fn dropping_a_drain_stops_it() {
    let server = api_server().await;
    let (_connected, stream) = blocked_drain(&server).await;
    assert!(still_evicting(&server).await);

    drop(stream);

    assert!(!still_evicting(&server).await);
}

#[tokio::test]
async fn disconnecting_stops_a_drain_without_a_result() {
    let server = api_server().await;
    let (mut connected, stream) = blocked_drain(&server).await;

    connected.sessions.disconnect("a").await;

    let mut status = stream.subscribe();
    assert!(
        status
            .wait_for(|status| status.result.is_some())
            .await
            .is_err()
    );
    assert!(!still_evicting(&server).await);
}
