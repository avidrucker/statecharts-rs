//! Working memory: the serializable value that *is* a running session.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::data::Data;

/// Everything needed to resume a session, including its live child charts.
///
/// It refers to states by id, so it can be stored as JSON and loaded by another
/// process that builds the same chart.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkingMemory {
    pub(crate) session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) parent_session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) invoke_id: Option<String>,
    #[serde(default)]
    pub(crate) depth: u32,
    pub(crate) running: bool,
    pub(crate) configuration: BTreeSet<String>,
    pub(crate) data: Data,
    #[serde(default)]
    pub(crate) history: BTreeMap<String, BTreeSet<String>>,
    #[serde(default)]
    pub(crate) data_initialized: BTreeSet<String>,
    /// Data that the start values set. With late binding, a state's own data is
    /// initialized when it is entered, and must not overwrite these (W3C 6.4.3).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) given: BTreeSet<String>,
    /// Invocations cancelled while their session ran, newest last. What such a session
    /// sent before it was cancelled may still be in the queue, and is ignored (W3C 6.4.3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) cancelled: Vec<String>,
    #[serde(default)]
    pub(crate) invocations: BTreeMap<String, Invocation>,
    #[serde(default)]
    pub(crate) next_id: u64,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub(crate) output: Value,
    /// The top-level `<final>` that ended the session. Its configuration is empty by
    /// then, as in SCXML's exitInterpreter and fulcrologic/statecharts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) final_state: Option<String>,
}

/// How to find a child's chart again after a restart.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ChildChart {
    /// Built into the invoke element.
    Inline,
    /// Looked up by name.
    Src(String),
    /// Parsed from text.
    Document(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Invocation {
    pub state: String,
    /// Position among the state's invoke elements.
    pub index: usize,
    /// Absent when the host runs the invocation.
    pub child: Option<Child>,
    pub done: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Child {
    pub chart: ChildChart,
    pub memory: Box<WorkingMemory>,
}

impl WorkingMemory {
    /// The session's id.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// False once a top-level final state has been entered.
    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Ids of the active states, ancestors included. After the session ends this
    /// still holds the last configuration, so the final state can be inspected.
    pub fn configuration(&self) -> &BTreeSet<String> {
        &self.configuration
    }

    /// Is the state active?
    pub fn in_state(&self, id: &str) -> bool {
        self.configuration.contains(id)
    }

    /// The data model.
    pub fn data(&self) -> &Data {
        &self.data
    }

    /// The final state's `done_data`, or null.
    pub fn output(&self) -> &Value {
        &self.output
    }

    /// The id of the top-level `<final>` that ended the session, once one has. The
    /// session is then in no state at all. fulcrologic/statecharts has no such field;
    /// see open question 1 in statecharts-py's `docs/open-questions.md`.
    pub fn final_state(&self) -> Option<&str> {
        self.final_state.as_deref()
    }

    /// The memory of a live child chart.
    pub fn child(&self, invoke_id: &str) -> Option<&WorkingMemory> {
        self.invocations.get(invoke_id)?.child.as_ref().map(|c| &*c.memory)
    }

    /// Ids of the current invocations. One that has finished stays listed until
    /// its state exits.
    pub fn invocation_ids(&self) -> impl Iterator<Item = &str> {
        self.invocations.keys().map(String::as_str)
    }
}
