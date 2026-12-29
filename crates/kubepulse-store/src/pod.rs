//! Reads a pod's health from its spec and status, for the table and the detail
//! panel alike. Causes are values, not text, because the interface translates
//! them. Reasons and messages stay as the cluster reported them.

use serde_json::Value;

use crate::row::Symbol;

/// Ordered by severity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Health {
    Neutral,
    Good,
    Attention,
    Failing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContainerKind {
    Regular,
    /// An init container that keeps running beside the regular ones.
    Sidecar,
    Init,
    Ephemeral,
}

impl ContainerKind {
    /// Whether tables count it, as part of what the pod runs.
    pub fn is_counted(self) -> bool {
        matches!(self, Self::Regular | Self::Sidecar)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContainerState {
    Unknown,
    Waiting,
    Running,
    Terminated,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Termination {
    pub reason: Option<Symbol>,
    pub exit_code: i64,
    pub finished: Option<Box<str>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Container {
    pub name: Symbol,
    pub kind: ContainerKind,
    pub state: ContainerState,
    pub health: Health,
    pub ready: bool,
    /// Why it is waiting or terminated.
    pub reason: Option<Symbol>,
    pub exit_code: Option<i64>,
    pub restarts: i64,
    /// How its previous run ended.
    pub last: Option<Termination>,
    /// The probe a running container has not passed.
    pub unpassed: Option<Probe>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Probe {
    Startup,
    Readiness,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cause {
    Deleting,
    CannotStart,
    Exited(i64),
    ProbeNotPassed(Probe),
    ReadinessGate,
    Unschedulable,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Issue {
    pub severity: Health,
    pub cause: Cause,
    pub container: Option<Symbol>,
    /// The cluster's reason or message.
    pub detail: Option<Symbol>,
}

fn symbol(value: &Value) -> Option<Symbol> {
    value
        .as_str()
        .filter(|text| !text.is_empty())
        .map(Symbol::from)
}

fn items(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn termination(state: &Value) -> Option<Termination> {
    let terminated = &state["terminated"];
    Some(Termination {
        exit_code: terminated["exitCode"].as_i64()?,
        reason: symbol(&terminated["reason"]),
        finished: terminated["finishedAt"].as_str().map(Into::into),
    })
}

fn container(spec: &Value, kind: ContainerKind, statuses: &Value) -> Container {
    let name = spec["name"].as_str().unwrap_or_default();
    let status = items(statuses)
        .find(|status| status["name"] == name)
        .unwrap_or(&Value::Null);
    let ready = status["ready"] == true;
    let current = &status["state"];
    let waiting = &current["waiting"];
    let ended = termination(current);

    let (state, health, reason) = if current["running"].is_object() {
        let health = if ready {
            Health::Good
        } else {
            Health::Attention
        };
        (ContainerState::Running, health, None)
    } else if let Some(ended) = &ended {
        let health = if ended.exit_code == 0 {
            Health::Neutral
        } else {
            Health::Failing
        };
        (ContainerState::Terminated, health, ended.reason.clone())
    } else if waiting.is_object() {
        let reason = symbol(&waiting["reason"]);
        let health = match reason.as_deref() {
            None | Some("ContainerCreating" | "PodInitializing") => Health::Attention,
            Some(_) => Health::Failing,
        };
        (ContainerState::Waiting, health, reason)
    } else {
        (ContainerState::Unknown, Health::Neutral, None)
    };

    let unpassed = if state != ContainerState::Running {
        None
    } else if status["started"] == false && spec["startupProbe"].is_object() {
        Some(Probe::Startup)
    } else if !ready && spec["readinessProbe"].is_object() {
        Some(Probe::Readiness)
    } else {
        None
    };

    Container {
        name: name.into(),
        kind,
        state,
        health,
        ready,
        reason,
        exit_code: ended.map(|ended| ended.exit_code),
        restarts: status["restartCount"].as_i64().unwrap_or(0),
        last: termination(&status["lastState"]),
        unpassed,
    }
}

/// Every container of the pod, in the order they start.
pub fn containers(pod: &Value) -> Vec<Container> {
    let (spec, status) = (&pod["spec"], &pod["status"]);
    let init = items(&spec["initContainers"]).map(|spec| {
        let kind = if spec["restartPolicy"] == "Always" {
            ContainerKind::Sidecar
        } else {
            ContainerKind::Init
        };
        container(spec, kind, &status["initContainerStatuses"])
    });
    let regular = items(&spec["containers"])
        .map(|spec| container(spec, ContainerKind::Regular, &status["containerStatuses"]));
    let ephemeral = items(&spec["ephemeralContainers"]).map(|spec| {
        container(
            spec,
            ContainerKind::Ephemeral,
            &status["ephemeralContainerStatuses"],
        )
    });
    init.chain(regular).chain(ephemeral).collect()
}

/// What is wrong with the pod, if anything.
pub fn issues(pod: &Value) -> Vec<Issue> {
    if pod["metadata"]["deletionTimestamp"].is_string() {
        // Its containers stop being ready, which is expected.
        return vec![Issue {
            severity: Health::Attention,
            cause: Cause::Deleting,
            container: None,
            detail: None,
        }];
    }
    if pod["status"]["phase"] == "Succeeded" {
        return Vec::new();
    }

    // A debugging session says nothing about the pod's own health.
    let mut containers = containers(pod);
    containers.retain(|container| container.kind != ContainerKind::Ephemeral);
    let failing = containers
        .iter()
        .filter(|container| container.health == Health::Failing)
        .map(|container| Issue {
            severity: Health::Failing,
            cause: container
                .exit_code
                .map_or(Cause::CannotStart, Cause::Exited),
            container: Some(container.name.clone()),
            detail: container.reason.clone(),
        });
    let probes = containers.iter().filter_map(|container| {
        Some(Issue {
            severity: Health::Attention,
            cause: Cause::ProbeNotPassed(container.unpassed?),
            container: Some(container.name.clone()),
            detail: None,
        })
    });
    let condition = |kind: &str| {
        items(&pod["status"]["conditions"])
            .find(|condition| condition["type"] == kind && condition["status"] == "False")
    };
    let unmet = |condition: &Value, cause| Issue {
        severity: Health::Attention,
        cause,
        container: None,
        detail: symbol(&condition["message"]),
    };
    let gate = condition("Ready")
        .filter(|condition| condition["reason"] == "ReadinessGatesNotReady")
        .map(|condition| unmet(condition, Cause::ReadinessGate));
    let unscheduled =
        condition("PodScheduled").map(|condition| unmet(condition, Cause::Unschedulable));

    failing
        .chain(probes)
        .chain(gate)
        .chain(unscheduled)
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn one(spec: Value, status: Value) -> Value {
        let mut spec = spec;
        let mut status = status;
        spec["name"] = json!("app");
        status["name"] = json!("app");
        json!({
            "spec": {"containers": [spec]},
            "status": {"phase": "Running", "containerStatuses": [status]},
        })
    }

    fn health(status: Value) -> Health {
        containers(&one(json!({}), status))[0].health
    }

    #[test]
    fn health_follows_the_container_state() {
        let waiting = |reason: &str| json!({"state": {"waiting": {"reason": reason}}});
        let ended = |code: i64| json!({"state": {"terminated": {"exitCode": code}}});
        let cases = [
            (
                json!({"ready": true, "state": {"running": {}}}),
                Health::Good,
            ),
            (
                json!({"ready": false, "state": {"running": {}}}),
                Health::Attention,
            ),
            (waiting("ContainerCreating"), Health::Attention),
            (waiting("PodInitializing"), Health::Attention),
            (waiting("CrashLoopBackOff"), Health::Failing),
            (waiting("CreateContainerError"), Health::Failing),
            (ended(0), Health::Neutral),
            (ended(137), Health::Failing),
            (json!({}), Health::Neutral),
        ];
        for (status, expected) in cases {
            assert_eq!(health(status.clone()), expected, "{status}");
        }
    }

    #[test]
    fn a_container_without_a_status_is_listed_as_neutral() {
        let pod = json!({"spec": {"containers": [{"name": "app"}]}});
        let containers = containers(&pod);
        assert_eq!(containers[0].state, ContainerState::Unknown);
        assert_eq!(containers[0].health, Health::Neutral);
    }

    #[test]
    fn every_kind_of_container_is_told_apart() {
        let pod = json!({"spec": {
            "initContainers": [{"name": "setup"}, {"name": "mesh", "restartPolicy": "Always"}],
            "containers": [{"name": "app"}],
            "ephemeralContainers": [{"name": "debug"}],
        }});
        let kinds: Vec<_> = containers(&pod)
            .iter()
            .map(|container| (container.name.to_string(), container.kind))
            .collect();
        assert_eq!(
            kinds,
            [
                ("setup".to_owned(), ContainerKind::Init),
                ("mesh".to_owned(), ContainerKind::Sidecar),
                ("app".to_owned(), ContainerKind::Regular),
                ("debug".to_owned(), ContainerKind::Ephemeral),
            ]
        );
    }

    #[test]
    fn the_last_termination_is_kept() {
        let pod = one(
            json!({}),
            json!({"restartCount": 2, "state": {"running": {}}, "lastState": {"terminated": {
                "reason": "OOMKilled", "exitCode": 137, "finishedAt": "2026-01-01T00:00:00Z",
            }}}),
        );
        let container = &containers(&pod)[0];
        assert_eq!(container.restarts, 2);
        let last = container.last.as_ref().unwrap();
        assert_eq!(last.reason.as_deref(), Some("OOMKilled"));
        assert_eq!(last.exit_code, 137);
        assert_eq!(last.finished.as_deref(), Some("2026-01-01T00:00:00Z"));
    }

    fn found(pod: &Value) -> Vec<(Health, Cause, Option<String>, Option<String>)> {
        issues(pod)
            .into_iter()
            .map(|issue| {
                (
                    issue.severity,
                    issue.cause,
                    issue.container.map(|name| name.to_string()),
                    issue.detail.map(|detail| detail.to_string()),
                )
            })
            .collect()
    }

    fn text(text: &str) -> Option<String> {
        Some(text.to_owned())
    }

    #[test]
    fn a_pod_being_deleted_has_only_that_issue() {
        let mut pod = one(
            json!({"readinessProbe": {}}),
            json!({"ready": false, "state": {"terminated": {"exitCode": 1}}}),
        );
        pod["metadata"] = json!({"deletionTimestamp": "2026-01-01T00:00:00Z"});
        assert_eq!(
            found(&pod),
            [(Health::Attention, Cause::Deleting, None, None)]
        );
    }

    #[test]
    fn a_succeeded_pod_has_no_issues() {
        let mut pod = one(
            json!({"readinessProbe": {}}),
            json!({"ready": false, "state": {"terminated": {"exitCode": 0}}}),
        );
        pod["status"]["phase"] = json!("Succeeded");
        pod["status"]["conditions"] =
            json!([{"type": "Ready", "status": "False", "reason": "PodCompleted"}]);
        assert_eq!(found(&pod), []);
    }

    #[test]
    fn failing_containers_give_their_reason_and_exit_code() {
        let pod = json!({
            "spec": {
                "initContainers": [{"name": "setup"}],
                "containers": [{"name": "app"}, {"name": "proxy"}],
            },
            "status": {
                "initContainerStatuses": [
                    {"name": "setup", "state": {"waiting": {"reason": "CrashLoopBackOff"}}},
                ],
                "containerStatuses": [
                    {"name": "app", "state": {"terminated": {"reason": "Error", "exitCode": 2}}},
                    {"name": "proxy", "state": {"waiting": {"reason": "PodInitializing"}}},
                ],
            },
        });
        assert_eq!(
            found(&pod),
            [
                (
                    Health::Failing,
                    Cause::CannotStart,
                    text("setup"),
                    text("CrashLoopBackOff")
                ),
                (
                    Health::Failing,
                    Cause::Exited(2),
                    text("app"),
                    text("Error")
                ),
            ]
        );
    }

    #[test]
    fn an_unpassed_probe_is_named() {
        let probes = json!({"startupProbe": {}, "readinessProbe": {}});
        let probe = |spec: &Value, started: bool, ready: bool| {
            found(&one(
                spec.clone(),
                json!({"started": started, "ready": ready, "state": {"running": {}}}),
            ))
        };
        let issue = |probe| {
            (
                Health::Attention,
                Cause::ProbeNotPassed(probe),
                text("app"),
                None,
            )
        };
        assert_eq!(probe(&probes, false, false), [issue(Probe::Startup)]);
        assert_eq!(probe(&probes, true, false), [issue(Probe::Readiness)]);
        assert_eq!(probe(&probes, true, true), []);
        assert_eq!(probe(&json!({}), false, false), []);
    }

    #[test]
    fn an_ephemeral_container_is_never_an_issue() {
        let pod = json!({
            "spec": {"ephemeralContainers": [{"name": "debug"}]},
            "status": {"ephemeralContainerStatuses": [
                {"name": "debug", "state": {"terminated": {"reason": "Error", "exitCode": 130}}},
            ]},
        });
        assert_eq!(containers(&pod)[0].health, Health::Failing);
        assert_eq!(found(&pod), []);
    }

    #[test]
    fn conditions_explain_gates_and_scheduling() {
        let conditions = |conditions: Value| found(&json!({"status": {"conditions": conditions}}));
        assert_eq!(
            conditions(json!([
                {"type": "Ready", "status": "False", "reason": "ReadinessGatesNotReady", "message": "gate"},
                {"type": "PodScheduled", "status": "True"},
            ])),
            [(Health::Attention, Cause::ReadinessGate, None, text("gate"))]
        );
        assert_eq!(
            conditions(json!([
                {"type": "Ready", "status": "False", "reason": "ContainersNotReady"},
                {"type": "PodScheduled", "status": "False", "message": "no nodes"},
            ])),
            [(
                Health::Attention,
                Cause::Unschedulable,
                None,
                text("no nodes")
            )]
        );
    }
}
