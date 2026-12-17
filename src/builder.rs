//! The chart-building DSL.

use std::sync::Arc;

use serde_json::Value;

use crate::chart::{Chart, ChartError};
use crate::expr::{
    cancel, expr, script, send, Action, Context, Expr, IntoActions, IntoOps, Payload,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Root,
    State,
    Parallel,
    Final,
    ShallowHistory,
    DeepHistory,
}

/// When `<data>` elements get their values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Binding {
    /// All at start-up.
    #[default]
    Early,
    /// Each one when its state is first entered. Until then it reads as null.
    Late,
}

/// A transition under construction. See [`on`] and [`eventless`].
#[derive(Clone, Debug, Default)]
pub struct Transition {
    pub(crate) event: Option<String>,
    pub(crate) cond: Option<Expr>,
    pub(crate) label: Option<String>,
    pub(crate) targets: Vec<String>,
    pub(crate) internal: bool,
    pub(crate) content: Vec<Action>,
    /// How many child states were added before this transition. Building the chart
    /// replaces it with the index of the next state.
    pub(crate) slot: usize,
}

/// A transition taken when an event matches any of the space-separated
/// descriptors.
pub fn on(event: impl Into<String>) -> Transition {
    Transition { event: Some(event.into()), ..Default::default() }
}

/// A transition that is tried whenever the chart settles, without an event.
pub fn eventless() -> Transition {
    Transition::default()
}

impl Transition {
    /// Add a target state. Several targets must lie in different regions of a
    /// parallel state.
    pub fn target(mut self, id: impl Into<String>) -> Self {
        self.targets.push(id.into());
        self
    }

    /// Only take the transition if the guard holds.
    pub fn when<F>(self, guard: F) -> Self
    where
        F: Fn(&Context<'_>) -> bool + Send + Sync + 'static,
    {
        self.cond(expr(guard))
    }

    /// Like [`Transition::when`], for any expression.
    pub fn cond(mut self, cond: impl Into<Expr>) -> Self {
        self.cond = Some(cond.into());
        self
    }

    /// Text for the guard in rendered diagrams.
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = Some(text.into());
        self
    }

    /// Do not leave the source state if every target is inside it.
    pub fn internal(mut self) -> Self {
        self.internal = true;
        self
    }

    /// Add executable content, run between exiting and entering states.
    pub fn run(mut self, content: impl IntoActions) -> Self {
        self.content.extend(content.into_actions());
        self
    }
}

#[derive(Clone, Debug)]
pub(crate) enum InvokeSource {
    Chart(Arc<Chart>),
    Src(Expr),
    Document(Expr),
}

/// Something started when a state is entered and stopped when it is exited.
#[derive(Clone, Debug)]
pub struct Invoke {
    pub(crate) source: InvokeSource,
    pub(crate) kind: Option<Expr>,
    pub(crate) id: Option<String>,
    pub(crate) id_location: Option<String>,
    pub(crate) autoforward: bool,
    pub(crate) payload: Payload,
    pub(crate) finalize: Vec<Action>,
}

impl Invoke {
    pub(crate) fn new(source: InvokeSource) -> Self {
        Invoke {
            source,
            kind: None,
            id: None,
            id_location: None,
            autoforward: false,
            payload: Payload::default(),
            finalize: Vec::new(),
        }
    }

    /// Run a child chart.
    pub fn chart(chart: impl Into<Arc<Chart>>) -> Self {
        Invoke::new(InvokeSource::Chart(chart.into()))
    }

    /// Run a child chart found by name: one registered with
    /// [`Machine::with_chart`](crate::Machine::with_chart), or one the chart
    /// loader can produce.
    pub fn src(src: impl Into<Expr>) -> Self {
        Invoke::new(InvokeSource::Src(src.into()))
    }

    /// Run a child chart from SCXML text that is computed at run time. Needs the
    /// `scxml` feature; without it the invocation fails with `error.communication`.
    pub fn document(text: impl Into<Expr>) -> Self {
        Invoke::new(InvokeSource::Document(text.into()))
    }

    /// Ask the host to do the work. `kind` must be registered with
    /// [`Machine::with_host_invocation`](crate::Machine::with_host_invocation).
    pub fn host(kind: impl Into<Expr>, src: impl Into<Expr>) -> Self {
        let mut i = Invoke::src(src);
        i.kind = Some(kind.into());
        i
    }

    /// The id used in `done.invoke.<id>` and `#_<id>`. Generated if not set.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Store the generated id at a data location.
    pub fn id_location(mut self, location: impl Into<String>) -> Self {
        self.id_location = Some(location.into());
        self
    }

    /// Forward every external event to the invocation.
    pub fn autoforward(mut self) -> Self {
        self.autoforward = true;
        self
    }

    /// Pass a value. A child chart only accepts names that it declares with
    /// `data` at its top level or in any of its states.
    pub fn param(mut self, name: impl Into<String>, value: impl Into<Expr>) -> Self {
        self.payload.params.push((name.into(), value.into()));
        self
    }

    /// Pass these data model locations under their own names.
    pub fn namelist<S: Into<String>>(mut self, names: impl IntoIterator<Item = S>) -> Self {
        self.payload.namelist.extend(names.into_iter().map(Into::into));
        self
    }

    /// Run content when an event arrives from this invocation, before guards
    /// see the event.
    pub fn finalize(mut self, content: impl IntoActions) -> Self {
        self.finalize.extend(content.into_actions());
        self
    }
}

/// A state under construction. See [`statechart`], [`state`], [`parallel`],
/// [`final_state`], [`history`] and [`deep_history`].
#[derive(Clone, Debug)]
pub struct State {
    pub(crate) id: String,
    pub(crate) kind: Kind,
    pub(crate) name: String,
    pub(crate) binding: Binding,
    pub(crate) initial: Vec<String>,
    pub(crate) initial_content: Vec<Action>,
    pub(crate) children: Vec<State>,
    pub(crate) transitions: Vec<Transition>,
    pub(crate) on_entry: Vec<Vec<Action>>,
    pub(crate) on_exit: Vec<Vec<Action>>,
    pub(crate) data: Vec<(String, Expr)>,
    pub(crate) done_data: Option<Payload>,
    pub(crate) invokes: Vec<Invoke>,
}

impl State {
    pub(crate) fn new(kind: Kind, id: impl Into<String>) -> Self {
        State {
            id: id.into(),
            kind,
            name: String::new(),
            binding: Binding::Early,
            initial: Vec::new(),
            initial_content: Vec::new(),
            children: Vec::new(),
            transitions: Vec::new(),
            on_entry: Vec::new(),
            on_exit: Vec::new(),
            data: Vec::new(),
            done_data: None,
            invokes: Vec::new(),
        }
    }

    /// The child entered by default. Without this, the first child is used.
    pub fn initial(mut self, id: impl Into<String>) -> Self {
        self.initial.push(id.into());
        self
    }

    /// Like [`State::initial`], with content to run when the default is taken.
    pub fn initial_with(mut self, id: impl Into<String>, content: impl IntoActions) -> Self {
        self.initial_content.extend(content.into_actions());
        self.initial(id)
    }

    /// Add a child state.
    pub fn child(mut self, state: State) -> Self {
        self.children.push(state);
        self
    }

    /// Add a transition. Order matters: the first match wins, and when several
    /// transitions are taken together, their content runs in the order in which they
    /// and the child states were added.
    pub fn transition(mut self, t: Transition) -> Self {
        self.push_transition(t);
        self
    }

    pub(crate) fn push_transition(&mut self, mut t: Transition) {
        t.slot = self.children.len();
        self.transitions.push(t);
    }

    /// Go to `target` when `event` arrives.
    pub fn on(self, event: impl Into<String>, target: impl Into<String>) -> Self {
        self.transition(on(event).target(target))
    }

    /// Run a closure when `event` arrives, without leaving the state.
    pub fn handle<T, F>(self, event: impl Into<String>, f: F) -> Self
    where
        T: IntoOps,
        F: Fn(&Context<'_>) -> T + Send + Sync + 'static,
    {
        self.transition(on(event).run(script(f)))
    }

    /// Add a block of content to run on entry. An error stops its own block only.
    pub fn on_entry(mut self, content: impl IntoActions) -> Self {
        self.on_entry.push(content.into_actions());
        self
    }

    /// Add a block of content to run on exit. An error stops its own block only.
    pub fn on_exit(mut self, content: impl IntoActions) -> Self {
        self.on_exit.push(content.into_actions());
        self
    }

    /// Declare a data model location and its initial value.
    pub fn data(mut self, location: impl Into<String>, value: impl Into<Expr>) -> Self {
        self.data.push((location.into(), value.into()));
        self
    }

    /// Declare a location without a value.
    pub fn declare(self, location: impl Into<String>) -> Self {
        self.data(location, Value::Null)
    }

    /// For a final state: the data of the resulting `done.state.*` or
    /// `done.invoke.*` event.
    pub fn done_data(mut self, value: impl Into<Expr>) -> Self {
        self.done_data = Some(Payload { content: Some(value.into()), ..Default::default() });
        self
    }

    /// Run an invocation while the state is active.
    pub fn invoke(mut self, invoke: Invoke) -> Self {
        self.invokes.push(invoke);
        self
    }

    /// Send `event` to this session after `delay`, unless the state exits first.
    pub fn send_after(
        self,
        id: impl Into<String>,
        delay: impl Into<Expr>,
        event: impl Into<String>,
    ) -> Self {
        let id = id.into();
        self.on_entry(send(event.into()).id(id.clone()).delay(delay)).on_exit(cancel(id))
    }

    /// The chart's name, visible as `_name`. Only meaningful on the root.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// When data is initialized. Only meaningful on the root.
    pub fn binding(mut self, binding: Binding) -> Self {
        self.binding = binding;
        self
    }

    /// Validate the tree and index it for execution.
    pub fn build(self) -> Result<Chart, ChartError> {
        Chart::new(self)
    }
}

/// The root of a chart. Finish it with [`State::build`].
pub fn statechart() -> State {
    State::new(Kind::Root, "")
}

/// An atomic or compound state. An empty id is replaced by a generated one.
pub fn state(id: impl Into<String>) -> State {
    State::new(Kind::State, id)
}

/// A state whose children are all active at once.
pub fn parallel(id: impl Into<String>) -> State {
    State::new(Kind::Parallel, id)
}

/// A final state. Entering one directly below the root ends the session.
pub fn final_state(id: impl Into<String>) -> State {
    State::new(Kind::Final, id)
}

/// Remembers which direct children of its parent were active. `default` is
/// entered when the parent has not been exited yet.
pub fn history(id: impl Into<String>, default: impl Into<String>) -> State {
    State::new(Kind::ShallowHistory, id).transition(eventless().target(default))
}

/// Remembers every active descendant of its parent.
pub fn deep_history(id: impl Into<String>, default: impl Into<String>) -> State {
    State::new(Kind::DeepHistory, id).transition(eventless().target(default))
}

/// A decision state: the first branch whose guard holds is taken, or `otherwise`.
pub fn choice<F, S>(
    id: impl Into<String>,
    branches: impl IntoIterator<Item = (F, S)>,
    otherwise: impl Into<String>,
) -> State
where
    F: Fn(&Context<'_>) -> bool + Send + Sync + 'static,
    S: Into<String>,
{
    branches
        .into_iter()
        .fold(state(id), |s, (guard, target)| s.transition(eventless().when(guard).target(target)))
        .transition(eventless().target(otherwise))
}

/// A targetless transition that applies one assignment.
pub fn assign_on(
    event: impl Into<String>,
    location: impl Into<String>,
    value: impl Into<Expr>,
) -> Transition {
    on(event).run(crate::expr::assign(location, value))
}
