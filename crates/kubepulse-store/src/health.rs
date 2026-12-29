//! What is wrong with an object, for the table and the detail panel alike.
//! Causes are values, not text, because the interface translates them. Reasons
//! and messages stay as the cluster reported them.

use serde_json::Value;

use crate::{pod::Probe, row::Symbol};

/// Ordered by severity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Health {
    Neutral,
    Good,
    Attention,
    Failing,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Cause {
    Deleting,
    CannotStart,
    Exited(i64),
    ProbeNotPassed(Probe),
    ReadinessGate,
    Unschedulable,
    NodeNotReady,
    /// A node condition that names a problem, such as `DiskPressure`.
    NodeCondition(Symbol),
    Cordoned,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Issue {
    pub severity: Health,
    pub cause: Cause,
    pub container: Option<Symbol>,
    /// The cluster's reason or message.
    pub detail: Option<Symbol>,
}

pub(crate) fn symbol(value: &Value) -> Option<Symbol> {
    value
        .as_str()
        .filter(|text| !text.is_empty())
        .map(Symbol::from)
}

pub(crate) fn items(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}
