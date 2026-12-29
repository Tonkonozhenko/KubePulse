//! How an object's health is worded and drawn, for the table and the detail panel
//! alike.

use chrono::{DateTime, TimeDelta, Utc};
use gpui_kit::{component::tooltip::Tooltip, *};
use kubepulse_store::{
    Cell, Containers, Restarts,
    health::{Cause, Health, Issue},
    pod::{ContainerState, Probe, Termination},
};
use rust_i18n::t;

use crate::{
    age::age,
    status::{Tone, status_tag, status_tone},
};

/// A containers cell's squares and the gap between them.
pub const SQUARE: f32 = 8.;
pub const SQUARE_GAP: f32 = 2.;
const MAX_SQUARES: usize = 10;

pub fn health_tone(health: Health) -> Tone {
    match health {
        Health::Neutral => Tone::Neutral,
        Health::Good => Tone::Success,
        Health::Attention => Tone::Warning,
        Health::Failing => Tone::Danger,
    }
}

/// The color of a status cell: the worst of its text and its issues.
pub fn status_cell_tone(cell: &Cell) -> Tone {
    issues(cell)
        .iter()
        .map(|issue| health_tone(issue.severity))
        .fold(status_tone(&cell.text()), Tone::worst)
}

fn issues(cell: &Cell) -> &[Issue] {
    match cell {
        Cell::Flagged(flagged) => &flagged.issues,
        _ => &[],
    }
}

/// Whether this is the status of a node that accepts no new pods.
pub fn is_cordoned(cell: &Cell) -> bool {
    issues(cell)
        .iter()
        .any(|issue| issue.cause == Cause::Cordoned)
}

fn with_reason(text: String, reason: Option<&str>) -> String {
    match reason {
        Some(reason) => t!("pod.with_reason", text = text, reason = reason).to_string(),
        None => text,
    }
}

fn issue_text(issue: &Issue) -> String {
    let text = match &issue.cause {
        Cause::Deleting => t!("pod.deleting"),
        Cause::CannotStart => t!("pod.cannot_start"),
        Cause::Exited(code) => t!("pod.exited", code = code),
        Cause::ProbeNotPassed(Probe::Startup) => t!("pod.startup_probe"),
        Cause::ProbeNotPassed(Probe::Readiness) => t!("pod.readiness_probe"),
        Cause::ReadinessGate => t!("pod.readiness_gate"),
        Cause::Unschedulable => t!("pod.unschedulable"),
        Cause::NodeNotReady => t!("node.not_ready"),
        Cause::NodeCondition(kind) => kind.to_string().into(),
        Cause::Cordoned => t!("node.cordoned"),
    };
    let text = match &issue.container {
        Some(name) => t!("pod.container_line", name = name, text = text),
        None => text,
    };
    with_reason(text.to_string(), issue.detail.as_deref())
}

/// What is wrong with the object, one line each, or `None` if nothing is.
pub fn issues_text(cell: &Cell) -> Option<String> {
    let lines: Vec<String> = issues(cell).iter().map(issue_text).collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// An element that shows `text` on hover.
pub fn explained(id: impl Into<ElementId>, text: String) -> Stateful<Div> {
    let text = SharedString::from(text);
    div()
        .id(id)
        .tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
}

/// A status as a tag, with its issues on hover under the id `id`.
pub fn status_badge(id: impl Into<ElementId>, cell: &Cell) -> AnyElement {
    let tag = status_tag(cell.text().into_owned(), status_cell_tone(cell));
    match issues_text(cell) {
        Some(issues) => explained(id, issues)
            .child(tag)
            .test_support()
            .into_any_element(),
        None => tag.into_any_element(),
    }
}

/// A container's state in a word or two.
pub fn state_text(state: ContainerState, health: Health) -> String {
    match (state, health) {
        (ContainerState::Running, _) => t!("container.running"),
        (ContainerState::Waiting, _) => t!("container.waiting"),
        (ContainerState::Terminated, Health::Failing) => t!("container.failed"),
        (ContainerState::Terminated, _) => t!("container.completed"),
        (ContainerState::Unknown, _) => t!("container.unknown"),
    }
    .to_string()
}

/// Every counted container's state in words, one line each.
pub fn containers_text(containers: &Containers) -> String {
    let lines: Vec<String> = containers
        .0
        .iter()
        .map(|container| {
            let text = match (container.state, container.health) {
                (ContainerState::Running, Health::Good) => t!("container.ready").to_string(),
                (ContainerState::Running, _) => t!("container.running_not_ready").to_string(),
                (state, health) => state_text(state, health),
            };
            let line = t!("pod.container_line", name = container.name, text = text);
            with_reason(line.to_string(), container.reason.as_deref())
        })
        .collect();
    lines.join("\n")
}

/// The squares a containers cell draws, and how many more there are with the
/// worst of their tones.
pub fn squares(containers: &Containers) -> (Vec<Tone>, Option<(usize, Tone)>) {
    let (shown, hidden) = containers.0.split_at(containers.0.len().min(MAX_SQUARES));
    let shown = shown
        .iter()
        .map(|container| health_tone(container.health))
        .collect();
    let worst = hidden.iter().map(|container| container.health).max();
    (shown, worst.map(|worst| (hidden.len(), health_tone(worst))))
}

pub fn hidden_text(count: usize) -> String {
    t!("container.more", count = count).to_string()
}

/// How long ago the pod last restarted, if that was within an hour.
fn recent_restart(restarts: &Restarts, now: DateTime<Utc>) -> Option<String> {
    let last = restarts.last.as_deref()?;
    let time = DateTime::parse_from_rfc3339(last).ok()?;
    (now.signed_duration_since(time) < TimeDelta::hours(1))
        .then(|| age(last, now))
        .flatten()
}

/// The total with the age of a recent restart, or `None` if none is recent.
pub fn recent_restarts_text(restarts: &Restarts, now: DateTime<Utc>) -> Option<String> {
    let age = recent_restart(restarts, now)?;
    Some(t!("pod.recent_restarts", total = restarts.total, age = age).to_string())
}

/// When and why the pod last restarted, if the cluster still says.
pub fn last_restart_text(restarts: &Restarts) -> Option<String> {
    let time = restarts.last.as_deref()?;
    let text = t!("pod.last_restart", time = time).to_string();
    Some(with_reason(text, restarts.reason.as_deref()))
}

/// A termination's reason, exit code, and exact time.
pub fn termination_text(last: &Termination) -> String {
    let parts: Vec<String> = last
        .reason
        .iter()
        .map(|reason| reason.to_string())
        .chain([t!("container.exit_code", code = last.exit_code).to_string()])
        .chain(last.finished.iter().map(|time| time.to_string()))
        .collect();
    t!("container.last", detail = parts.join(", ")).to_string()
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Utc};
    use kubepulse_store::Restarts;

    use super::recent_restarts_text;

    #[test]
    fn a_restart_is_recent_for_an_hour() {
        let recent = |now: &str| {
            let restarts = Restarts {
                total: 3,
                last: Some("2026-11-11T12:00:00Z".into()),
                reason: None,
            };
            let now = DateTime::parse_from_rfc3339(now).unwrap();
            recent_restarts_text(&restarts, now.with_timezone(&Utc))
        };
        assert_eq!(recent("2026-11-11T12:05:00Z").as_deref(), Some("3 (5m)"));
        assert_eq!(recent("2026-11-11T12:59:59Z").as_deref(), Some("3 (59m)"));
        assert_eq!(recent("2026-11-11T13:00:00Z"), None);
        // The cluster's clock can be ahead of this one.
        assert_eq!(recent("2026-11-11T11:59:00Z"), None);
    }
}
