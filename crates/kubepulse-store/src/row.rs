//! Compact rows. Everything an object does not need for its columns is dropped,
//! and repeated strings are shared. The interner frees a string when its last
//! row goes, so pods coming and going do not grow memory.

use std::{borrow::Cow, cmp::Ordering, sync::Arc};

use internment::ArcIntern;
use kubepulse_cluster::{Quantity, RawObject};
use serde_json::Value;
use serde_json_path::JsonPath;

use crate::{
    health::{Health, Issue},
    node,
    pod::{self, ContainerState},
};

pub type Symbol = ArcIntern<str>;

/// A table column, and where its cells come from.
#[derive(Clone, Debug)]
pub struct ColumnSpec {
    pub id: Arc<str>,
    source: Source,
}

#[derive(Clone, Debug)]
enum Source {
    /// Paths into the object, such as `.status.phase`. The first path with a
    /// value wins.
    Paths(Vec<JsonPath>),
    /// The same, with the pod's issues.
    PodStatus(Vec<JsonPath>),
    PodContainers,
    PodRestarts,
    NodeStatus,
    NodeRoles,
    Quantity(JsonPath),
}

#[derive(Debug)]
pub struct ColumnError(pub String);

impl std::fmt::Display for ColumnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid column path {:?}", self.0)
    }
}

impl std::error::Error for ColumnError {}

fn parse_path(path: &str) -> Result<JsonPath, ColumnError> {
    JsonPath::parse(&format!("${path}")).map_err(|_| ColumnError(path.to_owned()))
}

fn parse_paths(paths: &[impl AsRef<str>]) -> Result<Vec<JsonPath>, ColumnError> {
    paths.iter().map(|path| parse_path(path.as_ref())).collect()
}

fn first_value(paths: &[JsonPath], object: &Value) -> Cell {
    paths
        .iter()
        .map(|path| Cell::from_value(path.query(object).first()))
        .find(|cell| *cell != Cell::Empty)
        .unwrap_or(Cell::Empty)
}

impl ColumnSpec {
    pub fn new(id: &str, path: &str) -> Result<Self, ColumnError> {
        Self::first_of(id, &[path])
    }

    pub fn first_of(id: &str, paths: &[impl AsRef<str>]) -> Result<Self, ColumnError> {
        Ok(Self::from_source(id, Source::Paths(parse_paths(paths)?)))
    }

    /// A pod's status, which also carries what is wrong with the pod.
    pub fn pod_status(id: &str, paths: &[impl AsRef<str>]) -> Result<Self, ColumnError> {
        Ok(Self::from_source(
            id,
            Source::PodStatus(parse_paths(paths)?),
        ))
    }

    pub fn pod_containers(id: &str) -> Self {
        Self::from_source(id, Source::PodContainers)
    }

    pub fn pod_restarts(id: &str) -> Self {
        Self::from_source(id, Source::PodRestarts)
    }

    pub fn node_status(id: &str) -> Self {
        Self::from_source(id, Source::NodeStatus)
    }

    pub fn node_roles(id: &str) -> Self {
        Self::from_source(id, Source::NodeRoles)
    }

    pub fn quantity(id: &str, path: &str) -> Result<Self, ColumnError> {
        Ok(Self::from_source(id, Source::Quantity(parse_path(path)?)))
    }

    fn from_source(id: &str, source: Source) -> Self {
        Self {
            id: id.into(),
            source,
        }
    }

    pub fn evaluate(&self, object: &Value) -> Cell {
        match &self.source {
            Source::Paths(paths) => first_value(paths, object),
            Source::PodStatus(paths) => {
                let cell = first_value(paths, object);
                let issues = pod::issues(object);
                if cell == Cell::Empty || issues.is_empty() {
                    return cell;
                }
                Cell::Flagged(ArcIntern::new(Flagged {
                    text: (&*cell.text()).into(),
                    issues: issues.into(),
                }))
            }
            Source::PodContainers => Cell::containers(object),
            Source::PodRestarts => Cell::restarts(object),
            Source::NodeStatus => node::status(object),
            Source::NodeRoles => node::roles(object),
            Source::Quantity(path) => Cell::quantity(path.query(object).first()),
        }
    }
}

/// A status, and why it is worse than its text says.
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct Flagged {
    pub text: Symbol,
    pub issues: Box<[Issue]>,
}

/// One container as a table shows it. Restart counts and times stay out, so
/// that the pods of one workload share a value.
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct ContainerSummary {
    pub name: Symbol,
    pub state: ContainerState,
    pub health: Health,
    pub reason: Option<Symbol>,
}

/// The regular and sidecar containers of a pod.
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct Containers(pub Box<[ContainerSummary]>);

impl Containers {
    /// How many are ready.
    pub fn ready(&self) -> usize {
        self.0
            .iter()
            .filter(|container| container.health == Health::Good)
            .count()
    }

    /// How many are ready out of the total, such as `1/2`.
    pub fn summary(&self) -> String {
        format!("{}/{}", self.ready(), self.0.len())
    }

    /// The worst health, then how many containers need attention or fail.
    fn severity(&self) -> (Option<Health>, usize) {
        let affected = self
            .0
            .iter()
            .filter(|container| container.health >= Health::Attention)
            .count();
        (
            self.0.iter().map(|container| container.health).max(),
            affected,
        )
    }
}

/// The restarts of a pod whose containers have restarted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Restarts {
    pub total: i64,
    /// When the latest run that ended did so.
    pub last: Option<Box<str>>,
    pub reason: Option<Symbol>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cell {
    Empty,
    Number(i64),
    Text(Symbol),
    Flagged(ArcIntern<Flagged>),
    Containers(ArcIntern<Containers>),
    Restarts(Box<Restarts>),
    Quantity(Box<Quantity>),
}

impl Cell {
    fn from_value(value: Option<&Value>) -> Self {
        match value {
            None | Some(Value::Null) => Self::Empty,
            Some(Value::String(text)) => Self::Text(text.as_str().into()),
            Some(Value::Number(number)) if number.is_i64() => {
                number.as_i64().map_or(Self::Empty, Self::Number)
            }
            Some(other) => Self::Text(other.to_string().into()),
        }
    }

    /// Text that is not a quantity stays text.
    fn quantity(value: Option<&Value>) -> Self {
        match value.and_then(Value::as_str).and_then(Quantity::parse) {
            Some(quantity) => Self::Quantity(Box::new(quantity)),
            None => Self::from_value(value),
        }
    }

    fn containers(pod: &Value) -> Self {
        let containers: Box<[_]> = pod::containers(pod)
            .into_iter()
            .filter(|container| container.kind.is_counted())
            .map(|container| ContainerSummary {
                name: container.name,
                state: container.state,
                health: container.health,
                reason: container.reason,
            })
            .collect();
        if containers.is_empty() {
            Self::Empty
        } else {
            Self::Containers(ArcIntern::new(Containers(containers)))
        }
    }

    fn restarts(pod: &Value) -> Self {
        let mut counted = pod::containers(pod);
        counted.retain(|container| container.kind.is_counted());
        let total = counted.iter().map(|container| container.restarts).sum();
        if total == 0 {
            return Self::Number(0);
        }
        let last = counted
            .into_iter()
            .filter_map(|container| container.last)
            // The cluster writes every time in UTC and to the second, so they
            // order as text.
            .max_by(|a, b| a.finished.cmp(&b.finished));
        let (last, reason) = last.map_or((None, None), |last| (last.finished, last.reason));
        Self::Restarts(Box::new(Restarts {
            total,
            last,
            reason,
        }))
    }

    /// The value as text, which is what copying gives. Containers are drawn as
    /// squares instead, and copy as their ready count.
    pub fn text(&self) -> Cow<'_, str> {
        match self {
            Self::Empty => Cow::Borrowed(""),
            Self::Number(number) => number.to_string().into(),
            Self::Text(text) => Cow::Borrowed(text),
            Self::Flagged(flagged) => Cow::Borrowed(&flagged.text),
            Self::Containers(containers) => containers.summary().into(),
            Self::Restarts(restarts) => restarts.total.to_string().into(),
            Self::Quantity(quantity) => Cow::Borrowed(&quantity.text),
        }
    }

    /// Whether a text filter finds the cell. A containers cell shows no text, so
    /// only its reasons count. Container names do not, because a shared
    /// sidecar's name would match every pod.
    pub fn matches(&self, contains: impl Fn(&str) -> bool) -> bool {
        match self {
            Self::Containers(containers) => containers
                .0
                .iter()
                .filter_map(|container| container.reason.as_deref())
                .any(contains),
            Self::Quantity(quantity) => {
                contains(&quantity.text) || quantity.readable().is_some_and(|text| contains(&text))
            }
            _ => contains(&self.text()),
        }
    }

    fn number(&self) -> Option<i64> {
        match self {
            Self::Number(number) => Some(*number),
            Self::Restarts(restarts) => Some(restarts.total),
            _ => None,
        }
    }

    /// Sorts numbers and quantities by amount, containers by health, and the rest as text.
    /// Unlike values sort by kind, with empty cells first.
    pub fn compare(&self, other: &Self) -> Ordering {
        fn rank(cell: &Cell) -> u8 {
            match cell {
                Cell::Empty => 0,
                Cell::Number(_) | Cell::Restarts(_) => 1,
                Cell::Quantity(_) => 2,
                Cell::Containers(_) => 3,
                Cell::Text(_) | Cell::Flagged(_) => 4,
            }
        }
        match (self, other) {
            (Self::Containers(a), Self::Containers(b)) => a.severity().cmp(&b.severity()),
            (Self::Quantity(a), Self::Quantity(b)) => a.compare(b),
            (a, b) => match (a.number(), b.number()) {
                (Some(a), Some(b)) => a.cmp(&b),
                _ => rank(a).cmp(&rank(b)).then_with(|| a.text().cmp(&b.text())),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    pub kind: Symbol,
    pub name: Symbol,
    pub uid: Symbol,
}

/// One object as a table sees it. Rows are immutable, and a change replaces the
/// whole row, so snapshots can share them.
#[derive(Debug, PartialEq, Eq)]
pub struct Row {
    /// Stable across changes, so selection can follow an object.
    pub key: Arc<str>,
    pub name: Box<str>,
    pub namespace: Option<Symbol>,
    pub labels: Box<[(Symbol, Symbol)]>,
    pub owners: Box<[Owner]>,
    pub created: Option<Symbol>,
    pub cells: Box<[Cell]>,
}

impl Row {
    pub fn project(object: &RawObject, columns: &[ColumnSpec]) -> Self {
        Self {
            key: object.key.as_str().into(),
            name: object.name.as_str().into(),
            namespace: object.namespace.as_deref().map(Symbol::from),
            labels: object
                .labels
                .iter()
                .map(|(key, value)| (key.as_str().into(), value.as_str().into()))
                .collect(),
            owners: object
                .owners
                .iter()
                .map(|owner| Owner {
                    kind: owner.kind.as_str().into(),
                    name: owner.name.as_str().into(),
                    uid: owner.uid.as_str().into(),
                })
                .collect(),
            created: object.created.as_deref().map(Symbol::from),
            cells: columns
                .iter()
                .map(|column| column.evaluate(&object.data))
                .collect(),
        }
    }

    pub fn label(&self, key: &str) -> Option<&str> {
        self.labels
            .iter()
            .find(|(k, _)| &**k == key)
            .map(|(_, value)| &**value)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use kubepulse_cluster::OwnerReference;
    use serde_json::json;

    use super::*;

    fn object() -> RawObject {
        RawObject {
            key: "uid-1".into(),
            name: "web-1".into(),
            namespace: Some("prod".into()),
            labels: BTreeMap::from([("app".to_owned(), "web".to_owned())]),
            owners: vec![OwnerReference {
                kind: "ReplicaSet".into(),
                name: "web".into(),
                uid: "uid-0".into(),
            }],
            created: Some("2026-01-01T00:00:00Z".into()),
            data: json!({
                "metadata": {"labels": {"app.kubernetes.io/name": "web"}},
                "spec": {"containers": [{"image": "nginx:1"}, {"image": "envoy:2"}]},
                "status": {"phase": "Running", "restarts": 3, "ready": true, "conditions": null},
            }),
        }
    }

    fn cell(path: &str) -> Cell {
        let column = ColumnSpec::new("c", path).unwrap();
        Row::project(&object(), &[column]).cells[0].clone()
    }

    #[test]
    fn evaluates_declarative_paths() {
        assert_eq!(cell(".status.phase"), Cell::Text("Running".into()));
        assert_eq!(
            cell(".spec.containers[1].image"),
            Cell::Text("envoy:2".into())
        );
        assert_eq!(
            cell(".metadata.labels['app.kubernetes.io/name']"),
            Cell::Text("web".into())
        );
        assert_eq!(cell(".status.restarts"), Cell::Number(3));
        assert_eq!(cell(".status.ready"), Cell::Text("true".into()));
    }

    #[test]
    fn missing_and_null_fields_are_empty() {
        assert_eq!(cell(".status.nope"), Cell::Empty);
        assert_eq!(cell(".status.conditions"), Cell::Empty);
    }

    fn first_of(paths: &[&str], data: &Value) -> Cell {
        ColumnSpec::first_of("c", paths).unwrap().evaluate(data)
    }

    #[test]
    fn the_first_path_with_a_value_wins() {
        let data = object().data;
        let phase = Cell::Text("Running".into());
        assert_eq!(first_of(&[".status.phase", ".nope"], &data), phase);
        assert_eq!(first_of(&[".nope", ".status.phase"], &data), phase);
        assert_eq!(
            first_of(&[".status.conditions", ".status.phase"], &data),
            phase
        );
        assert_eq!(first_of(&[".nope", ".status.nope"], &data), Cell::Empty);
    }

    #[test]
    fn a_waiting_container_reason_comes_before_the_phase() {
        let paths = [
            ".status.containerStatuses[?(@.state.waiting)].state.waiting.reason",
            ".status.phase",
        ];
        let crashing = json!({"status": {"phase": "Running", "containerStatuses": [
            {"state": {"running": {}}},
            {"state": {"waiting": {"reason": "CrashLoopBackOff"}}},
        ]}});
        let healthy = json!({"status": {"phase": "Running", "containerStatuses": [
            {"state": {"running": {}}},
        ]}});
        assert_eq!(
            first_of(&paths, &crashing),
            Cell::Text("CrashLoopBackOff".into())
        );
        assert_eq!(first_of(&paths, &healthy), Cell::Text("Running".into()));
    }

    #[test]
    fn an_invalid_path_anywhere_rejects_the_column() {
        assert!(ColumnSpec::first_of("c", &[".status.phase", "["]).is_err());
    }

    #[test]
    fn keeps_identity_fields() {
        let row = Row::project(&object(), &[]);
        assert_eq!(&*row.key, "uid-1");
        assert_eq!(&*row.name, "web-1");
        assert_eq!(row.namespace.as_deref(), Some("prod"));
        assert_eq!(row.label("app"), Some("web"));
        assert_eq!(&*row.owners[0].kind, "ReplicaSet");
    }

    #[test]
    fn repeated_strings_share_one_allocation() {
        let (one, two) = (Row::project(&object(), &[]), Row::project(&object(), &[]));
        let (one, two) = (one.namespace.unwrap(), two.namespace.unwrap());
        assert!(std::ptr::eq(&*one, &*two));
    }

    #[test]
    fn a_cell_stays_as_small_as_its_text() {
        // The size of a cell that holds nothing but text or a number.
        #[expect(dead_code)]
        enum Plain {
            Empty,
            Number(i64),
            Text(Symbol),
        }
        assert_eq!(size_of::<Cell>(), size_of::<Plain>());
    }

    fn pod_status(pod: &Value) -> Cell {
        ColumnSpec::pod_status("c", &[".status.phase"])
            .unwrap()
            .evaluate(pod)
    }

    #[test]
    fn a_pod_status_carries_issues_only_when_there_are_any() {
        let pod = |ready: bool| {
            json!({
                "spec": {"containers": [{"name": "app", "readinessProbe": {}}]},
                "status": {"phase": "Running", "containerStatuses": [
                    {"name": "app", "ready": ready, "state": {"running": {}}},
                ]},
            })
        };
        assert_eq!(pod_status(&pod(true)), Cell::Text("Running".into()));
        let Cell::Flagged(flagged) = pod_status(&pod(false)) else {
            panic!("the pod has an issue");
        };
        assert_eq!(&*flagged.text, "Running");
        assert_eq!(flagged.issues.len(), 1);
    }

    fn restarted(statuses: Value, init_statuses: Value) -> Value {
        json!({
            "spec": {
                "initContainers": [{"name": "setup"}, {"name": "mesh", "restartPolicy": "Always"}],
                "containers": [{"name": "app"}],
            },
            "status": {"containerStatuses": statuses, "initContainerStatuses": init_statuses},
        })
    }

    #[test]
    fn restarts_sum_regular_and_sidecar_containers() {
        let ended = |reason: &str, finished: &str| json!({"terminated": {"reason": reason, "exitCode": 1, "finishedAt": finished}});
        let pod = restarted(
            json!([{"name": "app", "restartCount": 2, "lastState": ended("Error", "2026-01-02T00:00:00Z")}]),
            json!([
                {"name": "setup", "restartCount": 7, "lastState": ended("Setup", "2026-01-09T00:00:00Z")},
                {"name": "mesh", "restartCount": 3, "lastState": ended("OOMKilled", "2026-01-03T00:00:00Z")},
            ]),
        );
        assert_eq!(
            ColumnSpec::pod_restarts("c").evaluate(&pod),
            Cell::Restarts(Box::new(Restarts {
                total: 5,
                last: Some("2026-01-03T00:00:00Z".into()),
                reason: Some("OOMKilled".into()),
            }))
        );
        let calm = restarted(json!([]), json!([{"name": "setup", "restartCount": 7}]));
        assert_eq!(
            ColumnSpec::pod_restarts("c").evaluate(&calm),
            Cell::Number(0)
        );
    }

    #[test]
    fn containers_count_regular_and_sidecar_ones() {
        let running = |name: &str, ready: bool| json!({"name": name, "ready": ready, "state": {"running": {}}});
        let pod = restarted(
            json!([running("app", false)]),
            json!([
                {"name": "setup", "state": {"terminated": {"exitCode": 0}}},
                running("mesh", true),
            ]),
        );
        let cell = ColumnSpec::pod_containers("c").evaluate(&pod);
        assert_eq!(cell.text(), "1/2");
    }

    #[test]
    fn a_quantity_copies_as_received_and_filters_by_either_form() {
        let column = ColumnSpec::quantity("c", ".memory").unwrap();
        let cell = column.evaluate(&json!({"memory": "32617988Ki"}));
        assert_eq!(cell.text(), "32617988Ki");
        for text in ["32617988Ki", "31.1Gi"] {
            assert!(cell.matches(|shown| shown == text), "{text}");
        }
        assert_eq!(
            column.evaluate(&json!({"memory": "lots"})),
            Cell::Text("lots".into())
        );
    }
}
