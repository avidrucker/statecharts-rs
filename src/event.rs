//! Events and SCXML event-name matching.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Identifies the SCXML event processor in `type`/`origintype` fields.
pub const SCXML_PROCESSOR: &str = "http://www.w3.org/TR/scxml/#SCXMLEventProcessor";

/// Where an event came from (`_event.type`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventKind {
    /// Raised by the engine itself, e.g. `error.execution`.
    Platform,
    /// Raised inside the chart by `raise`, `#_internal` sends and `done.state.*`.
    Internal,
    /// Delivered from outside, or through the event queue.
    #[default]
    External,
}

/// A statechart event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Dotted name, e.g. `error.network.timeout`.
    pub name: String,
    /// Payload. `Null` means "no data".
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub data: Value,
    /// Origin class.
    #[serde(default)]
    pub kind: EventKind,
    /// Id of the `send` that produced this event, if the author gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_id: Option<String>,
    /// A send target that reaches the sender.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// The event processor that delivered the event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_type: Option<String>,
    /// Set when the event came from an invocation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoke_id: Option<String>,
}

impl Event {
    /// An external event without data.
    pub fn new(name: impl Into<String>) -> Self {
        Event {
            name: name.into(),
            data: Value::Null,
            kind: EventKind::External,
            send_id: None,
            origin: None,
            origin_type: None,
            invoke_id: None,
        }
    }

    /// Attach a payload.
    pub fn with_data(mut self, data: impl Into<Value>) -> Self {
        self.data = data.into();
        self
    }

    /// Mark the event as coming from the invocation `id`.
    pub fn from_invocation(mut self, id: impl Into<String>) -> Self {
        self.invoke_id = Some(id.into());
        self
    }

    /// The `done.invoke.<id>` event a host sends when its invocation finishes.
    pub fn done_invoke(id: &str, data: impl Into<Value>) -> Self {
        Event::new(format!("done.invoke.{id}")).with_data(data).from_invocation(id)
    }

    pub(crate) fn with_kind(mut self, kind: EventKind) -> Self {
        self.kind = kind;
        self
    }

    /// The `_event` system variable. Every field is present; unset ones are null.
    pub fn to_value(&self) -> Value {
        json!({
            "name": self.name,
            "data": self.data,
            "type": self.kind,
            "sendid": self.send_id,
            "origin": self.origin,
            "origintype": self.origin_type,
            "invokeid": self.invoke_id,
        })
    }
}

impl From<&str> for Event {
    fn from(name: &str) -> Self {
        Event::new(name)
    }
}

impl From<String> for Event {
    fn from(name: String) -> Self {
        Event::new(name)
    }
}

/// True if any whitespace-separated descriptor matches `name`.
///
/// A descriptor matches when it equals the name or is a dot-delimited prefix of
/// it. `*` matches everything, and `foo.*` and `foo.` both mean `foo`.
pub fn event_matches(descriptors: &str, name: &str) -> bool {
    descriptors.split_whitespace().any(|d| {
        if d == "*" || d == ".*" {
            return true;
        }
        let d = d.strip_suffix(".*").or_else(|| d.strip_suffix('.')).unwrap_or(d);
        match name.strip_prefix(d) {
            Some(rest) => rest.is_empty() || rest.starts_with('.'),
            None => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::event_matches;

    /// Rule: W3C SCXML 3.12.1. A descriptor MUST match an event equal to it or starting with it and
    ///   a "."; "*" matches all; "error.*" and "error." match as "error"; a list matches if any
    ///   item does.
    /// Given: the pairs in the test.
    /// When: event_matches is called on each.
    /// Then: error matches error.network.timeout; error.* matches error; error. matches error.x;
    ///   "foo bar" matches bar.baz; * matches anything; err does not match error; error.network
    ///   does not match error; "" matches nothing.
    /// Kind: standard
    /// Catches: plain string prefixes (err matching error), or longer descriptors matching.
    #[test]
    fn matches_on_token_boundaries() {
        assert!(event_matches("error", "error.network.timeout"));
        assert!(event_matches("error.*", "error"));
        assert!(event_matches("error.", "error.x"));
        assert!(event_matches("foo bar", "bar.baz"));
        assert!(event_matches("*", "anything"));
        assert!(!event_matches("err", "error"));
        assert!(!event_matches("error.network", "error"));
        assert!(!event_matches("", "error"));
    }
}
