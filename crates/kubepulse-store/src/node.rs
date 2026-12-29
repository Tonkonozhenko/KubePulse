//! Reads a node's status and roles.

use internment::ArcIntern;
use serde_json::Value;

use crate::{
    health::{Cause, Health, Issue, items, symbol},
    row::{Cell, Flagged},
};

const ROLE_LABEL: &str = "node-role.kubernetes.io/";

fn issues(node: &Value) -> Vec<Issue> {
    let conditions = &node["status"]["conditions"];
    let issue = |severity, cause, detail| Issue {
        severity,
        cause,
        container: None,
        detail,
    };
    let not_ready = items(conditions)
        .find(|condition| condition["type"] == "Ready" && condition["status"] != "True")
        .map(|condition| {
            let message = symbol(&condition["message"]);
            issue(Health::Failing, Cause::NodeNotReady, message)
        });
    let problems = items(conditions)
        .filter(|condition| condition["status"] == "True")
        .filter_map(|condition| {
            let kind = symbol(&condition["type"])
                .filter(|kind| kind.ends_with("Pressure") || &**kind == "NetworkUnavailable")?;
            let message = symbol(&condition["message"]);
            Some(issue(Health::Failing, Cause::NodeCondition(kind), message))
        });
    let cordoned = (node["spec"]["unschedulable"] == true)
        .then(|| issue(Health::Attention, Cause::Cordoned, None));
    not_ready
        .into_iter()
        .chain(problems)
        .chain(cordoned)
        .collect()
}

/// Whether the node is ready and accepts pods, with its problems.
pub fn status(node: &Value) -> Cell {
    let ready = items(&node["status"]["conditions"]).find(|condition| condition["type"] == "Ready");
    let mut text = match ready {
        Some(ready) if ready["status"] == "True" => "Ready",
        Some(_) => "NotReady",
        None => "Unknown",
    }
    .to_owned();
    if node["spec"]["unschedulable"] == true {
        text.push_str(", SchedulingDisabled");
    }
    let text = text.into();
    let issues = issues(node);
    if issues.is_empty() {
        return Cell::Text(text);
    }
    Cell::Flagged(ArcIntern::new(Flagged {
        text,
        issues: issues.into(),
    }))
}

/// The roles its labels name, in alphabetical order.
pub fn roles(node: &Value) -> Cell {
    let mut roles: Vec<&str> = node["metadata"]["labels"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, _)| key.strip_prefix(ROLE_LABEL))
        .collect();
    if roles.is_empty() {
        return Cell::Empty;
    }
    roles.sort_unstable();
    Cell::Text(roles.join(", ").into())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn node(cordoned: bool, conditions: Value) -> Value {
        let spec = if cordoned {
            json!({"unschedulable": true})
        } else {
            json!({})
        };
        json!({"spec": spec, "status": {"conditions": conditions}})
    }

    fn read(node: &Value) -> (String, Vec<(Health, Cause, Option<String>)>) {
        let cell = status(node);
        let issues = match &cell {
            Cell::Flagged(flagged) => flagged
                .issues
                .iter()
                .map(|issue| {
                    let detail = issue.detail.as_ref().map(ToString::to_string);
                    (issue.severity, issue.cause.clone(), detail)
                })
                .collect(),
            _ => Vec::new(),
        };
        (cell.text().into_owned(), issues)
    }

    #[test]
    fn status_follows_the_ready_condition() {
        let ready = |status: &str| json!([{"type": "Ready", "status": status, "message": "why"}]);
        let not_ready = (Health::Failing, Cause::NodeNotReady, Some("why".to_owned()));
        assert_eq!(read(&node(false, ready("True"))), ("Ready".into(), vec![]));
        for status in ["False", "Unknown"] {
            assert_eq!(
                read(&node(false, ready(status))),
                ("NotReady".into(), vec![not_ready.clone()])
            );
        }
        assert_eq!(read(&node(false, json!([]))), ("Unknown".into(), vec![]));
        assert_eq!(
            read(&node(true, ready("False"))),
            (
                "NotReady, SchedulingDisabled".into(),
                vec![not_ready, (Health::Attention, Cause::Cordoned, None)]
            )
        );
    }

    #[test]
    fn active_pressure_and_a_missing_network_are_problems() {
        let conditions = json!([
            {"type": "MemoryPressure", "status": "False", "message": "fine"},
            {"type": "DiskPressure", "status": "True", "message": "full"},
            {"type": "NetworkUnavailable", "status": "True"},
            {"type": "Ready", "status": "True"},
            {"type": "Custom", "status": "True"},
        ]);
        assert_eq!(
            read(&node(false, conditions)),
            (
                "Ready".into(),
                vec![
                    (
                        Health::Failing,
                        Cause::NodeCondition("DiskPressure".into()),
                        Some("full".into())
                    ),
                    (
                        Health::Failing,
                        Cause::NodeCondition("NetworkUnavailable".into()),
                        None
                    ),
                ]
            )
        );
    }

    #[test]
    fn roles_come_from_labels_in_order() {
        let labeled = |labels: Value| roles(&json!({"metadata": {"labels": labels}}));
        assert_eq!(
            labeled(json!({
                "node-role.kubernetes.io/worker": "",
                "kubernetes.io/os": "linux",
                "node-role.kubernetes.io/control-plane": "",
            })),
            Cell::Text("control-plane, worker".into())
        );
        assert_eq!(
            labeled(json!({"node-role.kubernetes.io/worker": ""})),
            Cell::Text("worker".into())
        );
        assert_eq!(labeled(json!({"kubernetes.io/os": "linux"})), Cell::Empty);
    }
}
