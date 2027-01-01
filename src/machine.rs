//! The SCXML algorithm.
//!
//! [`Machine::start`] and [`Machine::step`] are pure: they take memory and an
//! event, and return new memory plus the [`Effect`]s the caller must carry out.
//! Internally a [`Run`] mirrors the imperative pseudocode of the W3C
//! recommendation: <https://www.w3.org/TR/scxml/#AlgorithmforSCXMLInterpretation>

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::builder::{Binding, Invoke, InvokeSource, Kind};
use crate::chart::{Chart, Trans, ROOT};
use crate::data::{is_identifier, root_key, Data, DataModel, FlatDataModel, Op};
use crate::event::{event_matches, Event, EventKind, SCXML_PROCESSOR};
use crate::expr::{Action, Context, ExecError, ExecutionModel, Expr, Payload, SendSpec};
use crate::memory::{Child, ChildChart, Invocation, WorkingMemory};

/// Nested invocations deeper than this fail with `error.execution`.
const MAX_INVOKE_DEPTH: u32 = 16;

/// An event on its way to a session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SendRequest {
    /// The event to deliver.
    pub event: Event,
    /// The sending session.
    pub source: String,
    /// The receiving session.
    pub target: String,
    /// How long to wait, in milliseconds.
    pub delay_ms: u64,
}

/// Work that a step leaves to its caller. Carry effects out in order.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Effect {
    /// Queue an event.
    Send(SendRequest),
    /// Drop the undelivered events that `session` sent with this id.
    Cancel {
        /// The session that sent them.
        session: String,
        /// The send id.
        send_id: String,
    },
    /// The session is over: drop its undelivered delayed events.
    EndSession {
        /// The finished session.
        session: String,
    },
    /// Start work that the host handles. Report back with
    /// [`Event::done_invoke`] or other events marked with the same invoke id.
    StartInvocation {
        /// The invoking session.
        session: String,
        /// Identifies the invocation.
        invoke_id: String,
        /// The registered kind.
        kind: String,
        /// What to run.
        src: Value,
        /// Parameters.
        params: Value,
    },
    /// Stop host work: its state was exited.
    StopInvocation {
        /// The invoking session.
        session: String,
        /// Identifies the invocation.
        invoke_id: String,
    },
    /// Pass an event on to host work that asked for `autoforward`.
    ForwardEvent {
        /// The invoking session.
        session: String,
        /// Identifies the invocation.
        invoke_id: String,
        /// The event.
        event: Event,
    },
    /// A `log` action ran.
    Log {
        /// The logging session.
        session: String,
        /// Optional label.
        label: Option<String>,
        /// The logged value.
        value: Value,
    },
}

/// The result of a step.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    /// The new working memory.
    pub memory: WorkingMemory,
    /// Effects to carry out, in order.
    pub effects: Vec<Effect>,
}

/// A problem with the chart or the stored memory, as opposed to a failing action
/// (which becomes an `error.execution` event inside the chart).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EngineError {
    /// Processing one event took too many steps. The chart probably has an
    /// eventless cycle, or keeps raising events.
    DidNotSettle {
        /// The limit that was hit.
        limit: usize,
    },
    /// The working memory names a state the chart does not have.
    UnknownState(String),
    /// The chart of a stored child session can no longer be loaded.
    ChildChart {
        /// The invocation.
        invoke_id: String,
        /// The cause.
        message: String,
    },
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::DidNotSettle { limit } => {
                write!(f, "did not settle within {limit} steps; the chart may loop forever")
            }
            EngineError::UnknownState(id) => {
                write!(f, "working memory refers to unknown state {id:?}")
            }
            EngineError::ChildChart { invoke_id, message } => {
                write!(f, "cannot load the chart of invocation {invoke_id:?}: {message}")
            }
        }
    }
}

impl std::error::Error for EngineError {}

type Result<T> = std::result::Result<T, EngineError>;
type Loader = Box<dyn Fn(&str) -> std::result::Result<Chart, String> + Send + Sync>;

/// Options for a new session.
#[derive(Clone, Debug, Default)]
pub struct StartOptions {
    /// The session id. Generated if absent.
    pub session_id: Option<String>,
    /// Data model values that override the chart's initial ones.
    pub data: Data,
}

/// A chart together with the models it runs under.
pub struct Machine {
    chart: Arc<Chart>,
    charts: HashMap<String, Arc<Chart>>,
    loader: Option<Loader>,
    host_invocations: BTreeSet<String>,
    data_model: Box<dyn DataModel>,
    execution_model: Box<dyn ExecutionModel>,
    continue_after_error: bool,
    max_steps: usize,
}

impl fmt::Debug for Machine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Machine").field("chart", &self.chart).finish_non_exhaustive()
    }
}

impl From<Chart> for Machine {
    fn from(chart: Chart) -> Self {
        Machine::new(chart)
    }
}

impl From<Chart> for Arc<Machine> {
    fn from(chart: Chart) -> Self {
        Arc::new(Machine::new(chart))
    }
}

impl Machine {
    /// A machine with the default models.
    pub fn new(chart: impl Into<Arc<Chart>>) -> Self {
        #[cfg(feature = "scxml")]
        let execution_model = Box::new(crate::ecma::EcmaModel::default());
        #[cfg(not(feature = "scxml"))]
        let execution_model = Box::new(crate::expr::ClosuresOnly);
        Machine {
            chart: chart.into(),
            charts: HashMap::new(),
            loader: None,
            host_invocations: BTreeSet::new(),
            data_model: Box::new(FlatDataModel),
            execution_model,
            continue_after_error: false,
            max_steps: 10_000,
        }
    }

    /// Register a chart that [`Invoke::src`] can name.
    pub fn with_chart(mut self, name: impl Into<String>, chart: impl Into<Arc<Chart>>) -> Self {
        self.charts.insert(name.into(), chart.into());
        self
    }

    /// Load charts on demand for names that are not registered. The loader runs
    /// again each time the child is stepped, so cache if loading is slow.
    pub fn with_chart_loader<F>(mut self, loader: F) -> Self
    where
        F: Fn(&str) -> std::result::Result<Chart, String> + Send + Sync + 'static,
    {
        self.loader = Some(Box::new(loader));
        self
    }

    /// Let the host run invocations of this kind, through
    /// [`Effect::StartInvocation`].
    pub fn with_host_invocation(mut self, kind: impl Into<String>) -> Self {
        self.host_invocations.insert(kind.into());
        self
    }

    /// Replace the data model.
    pub fn with_data_model(mut self, model: impl DataModel + 'static) -> Self {
        self.data_model = Box::new(model);
        self
    }

    /// Replace the model that evaluates source text.
    pub fn with_execution_model(mut self, model: impl ExecutionModel + 'static) -> Self {
        self.execution_model = Box::new(model);
        self
    }

    /// Keep running a block after one of its actions fails. SCXML requires the
    /// rest of the block to be skipped, which is the default here. The Clojure
    /// library continues unless it is given a strict environment.
    pub fn continue_after_error(mut self) -> Self {
        self.continue_after_error = true;
        self
    }

    /// Change how many steps one event may take (default 10,000).
    pub fn max_steps(mut self, limit: usize) -> Self {
        self.max_steps = limit;
        self
    }

    /// The main chart.
    pub fn chart(&self) -> &Chart {
        &self.chart
    }

    /// Start a session: initialize data, enter the initial states and settle.
    pub fn start(&self, options: StartOptions) -> Result<Step> {
        let memory = WorkingMemory {
            session_id: options.session_id.unwrap_or_else(generate_session_id),
            parent_session: None,
            invoke_id: None,
            depth: 0,
            running: true,
            configuration: BTreeSet::new(),
            data: Data::new(),
            history: BTreeMap::new(),
            data_initialized: BTreeSet::new(),
            given: BTreeSet::new(),
            cancelled: Vec::new(),
            invocations: BTreeMap::new(),
            next_id: 0,
        };
        let mut run = Run::new(self, &self.chart, memory)?;
        run.start(options.data)?;
        Ok(run.finish())
    }

    /// Process one external event to completion. Does nothing if the session has
    /// ended.
    pub fn step(&self, memory: &WorkingMemory, event: impl Into<Event>) -> Result<Step> {
        self.deliver(memory, &memory.session_id, event.into())
    }

    /// Like [`Machine::step`], for the session `target`: this one or any live
    /// child. Events for sessions that no longer exist are dropped.
    pub fn deliver(&self, memory: &WorkingMemory, target: &str, event: Event) -> Result<Step> {
        let mut run = Run::new(self, &self.chart, memory.clone())?;
        run.deliver(target, event)?;
        Ok(run.finish())
    }

    fn load_chart(&self, src: &str) -> std::result::Result<Arc<Chart>, String> {
        if let Some(c) = self.charts.get(src) {
            return Ok(c.clone());
        }
        match &self.loader {
            Some(load) => load(src).map(Arc::new),
            None => Err(format!("no chart is registered as {src:?}")),
        }
    }
}

fn generate_session_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("session-{nanos:x}-{}", COUNTER.fetch_add(1, Ordering::Relaxed))
}

fn parse_document(text: &str) -> std::result::Result<Arc<Chart>, String> {
    #[cfg(feature = "scxml")]
    return crate::scxml::from_str(text).map(Arc::new).map_err(|e| e.to_string());
    #[cfg(not(feature = "scxml"))]
    return Err(format!("the scxml feature is off; cannot parse {text:?}"));
}

/// Parse `"1.5s"`, `".5s"`, `"100ms"` or a number of milliseconds.
fn parse_delay(v: &Value) -> std::result::Result<u64, ExecError> {
    let bad = || ExecError::new(format!("invalid delay {v}"));
    let ms = match v {
        Value::Null => 0.0,
        Value::Number(n) => n.as_f64().ok_or_else(bad)?,
        Value::String(s) => {
            let s = s.trim();
            let (digits, scale) = if let Some(d) = s.strip_suffix("ms") {
                (d, 1.0)
            } else if let Some(d) = s.strip_suffix('s') {
                (d, 1000.0)
            } else {
                (s, 1.0)
            };
            digits.trim().parse::<f64>().map_err(|_| bad())? * scale
        }
        _ => return Err(bad()),
    };
    if !ms.is_finite() || ms < 0.0 {
        return Err(bad());
    }
    Ok(ms.round() as u64)
}

/// Whether a block ran to its end.
#[derive(PartialEq)]
enum Flow {
    Continue,
    Abort,
}

/// A selected transition and the state it belongs to.
#[derive(Clone, Copy)]
struct Enabled<'a> {
    source: usize,
    t: &'a Trans,
}

#[derive(Default)]
struct EntrySet<'a> {
    states: BTreeSet<usize>,
    default_entry: BTreeSet<usize>,
    /// Keyed by the parent of the history state.
    history_content: BTreeMap<usize, &'a [Action]>,
}

/// One call's mutable view of a session.
struct Run<'a> {
    machine: &'a Machine,
    chart: &'a Chart,
    mem: WorkingMemory,
    active: BTreeSet<usize>,
    history: BTreeMap<usize, BTreeSet<usize>>,
    initialized: BTreeSet<usize>,
    /// States entered in this macrostep whose invocations have not started.
    to_invoke: BTreeSet<usize>,
    internal: VecDeque<Event>,
    event: Option<Event>,
    effects: Vec<Effect>,
    steps: usize,
}

impl<'a> Run<'a> {
    fn new(machine: &'a Machine, chart: &'a Chart, mut mem: WorkingMemory) -> Result<Self> {
        let resolve = |ids: BTreeSet<String>| {
            ids.into_iter()
                .map(|id| chart.index_of(&id).ok_or(EngineError::UnknownState(id)))
                .collect::<Result<BTreeSet<usize>>>()
        };
        let active = resolve(std::mem::take(&mut mem.configuration))?;
        let initialized = resolve(std::mem::take(&mut mem.data_initialized))?;
        let history = std::mem::take(&mut mem.history)
            .into_iter()
            .map(|(id, states)| {
                let i = chart.index_of(&id).ok_or(EngineError::UnknownState(id))?;
                Ok((i, resolve(states)?))
            })
            .collect::<Result<_>>()?;
        Ok(Run {
            machine,
            chart,
            mem,
            active,
            history,
            initialized,
            to_invoke: BTreeSet::new(),
            internal: VecDeque::new(),
            event: None,
            effects: Vec::new(),
            steps: 0,
        })
    }

    fn finish(self) -> Step {
        let chart = self.chart;
        let ids = |set: BTreeSet<usize>| -> BTreeSet<String> {
            set.into_iter().map(|i| chart.node(i).id.clone()).collect()
        };
        let mut memory = self.mem;
        memory.configuration = ids(self.active);
        memory.data_initialized = ids(self.initialized);
        memory.history =
            self.history.into_iter().map(|(i, s)| (chart.node(i).id.clone(), ids(s))).collect();
        Step { memory, effects: self.effects }
    }

    // ---- Life cycle ------------------------------------------------------

    fn start(&mut self, overrides: Data) -> Result<()> {
        let chart = self.chart;
        for i in 0..chart.nodes().len() {
            if chart.binding() == Binding::Late && i != ROOT {
                for (location, _) in &chart.node(i).data {
                    self.mem.data.entry(root_key(location)).or_insert(Value::Null);
                }
            } else {
                self.initialize_data(i);
            }
        }
        let is_child = self.mem.parent_session.is_some();
        for (k, v) in overrides {
            // An invoked chart ignores values it does not declare.
            if !is_child || self.mem.data.contains_key(&k) {
                self.mem.given.insert(k.clone());
                self.mem.data.insert(k, v);
            }
        }
        let root = chart.node(ROOT);
        self.run_blocks(&root.on_entry);
        self.run_items(&root.initial.content);
        self.enter_states(&[Enabled { source: ROOT, t: &root.initial }]);
        self.macrostep()
    }

    fn deliver(&mut self, target: &str, event: Event) -> Result<()> {
        if target == self.mem.session_id {
            return if self.mem.running { self.external_event(event) } else { Ok(()) };
        }
        let child = self
            .mem
            .invocations
            .iter()
            .filter_map(|(id, inv)| {
                let sid = &inv.child.as_ref()?.memory.session_id;
                let below = target.strip_prefix(sid.as_str())?;
                (below.is_empty() || below.starts_with('/')).then(|| id.clone())
            })
            // Ids may contain slashes themselves; the longest match is the right one.
            .max_by_key(String::len);
        match child {
            Some(id) => self.step_child(&id, target, event),
            None => Ok(()),
        }
    }

    fn external_event(&mut self, event: Event) -> Result<()> {
        let chart = self.chart;
        if event.invoke_id.as_ref().is_some_and(|id| {
            self.mem.cancelled.contains(id) && !self.mem.invocations.contains_key(id)
        }) {
            // W3C 6.4.3: once an invocation is cancelled, ignore what its session sends.
            return Ok(());
        }
        self.event = Some(event.clone());
        if let Some(id) = &event.invoke_id {
            if let Some(inv) = self.mem.invocations.get_mut(id) {
                if inv.child.is_none() && event.name == format!("done.invoke.{id}") {
                    inv.done = true;
                }
                let spec = invoke_spec(chart, inv);
                if let Some(spec) = spec {
                    self.run_items(&spec.finalize);
                }
            }
        }
        for (id, inv) in &self.mem.invocations {
            if inv.done || !invoke_spec(chart, inv).is_some_and(|s| s.autoforward) {
                continue;
            }
            self.effects.push(match &inv.child {
                Some(child) => Effect::Send(SendRequest {
                    event: event.clone(),
                    source: self.mem.session_id.clone(),
                    target: child.memory.session_id.clone(),
                    delay_ms: 0,
                }),
                None => Effect::ForwardEvent {
                    session: self.mem.session_id.clone(),
                    invoke_id: id.clone(),
                    event: event.clone(),
                },
            });
        }
        let enabled = self.select(Some(&event.name));
        self.microstep(&enabled);
        self.macrostep()
    }

    /// Settle, start invocations, and repeat while that raises internal events.
    fn macrostep(&mut self) -> Result<()> {
        loop {
            self.settle()?;
            if !self.mem.running {
                self.exit_interpreter();
                return Ok(());
            }
            for i in std::mem::take(&mut self.to_invoke) {
                for (k, spec) in self.chart.node(i).invokes.iter().enumerate() {
                    if let Err(e) = self.start_invocation(i, k, spec)? {
                        self.raise_error(e);
                    }
                }
            }
            if self.internal.is_empty() {
                return Ok(());
            }
        }
    }

    fn settle(&mut self) -> Result<()> {
        while self.mem.running {
            self.steps += 1;
            if self.steps > self.machine.max_steps {
                return Err(EngineError::DidNotSettle { limit: self.machine.max_steps });
            }
            let mut enabled = self.select(None);
            if enabled.is_empty() {
                // A failing guard may just have queued an error, so look after selecting.
                let Some(event) = self.internal.pop_front() else {
                    return Ok(());
                };
                let name = event.name.clone();
                self.event = Some(event);
                enabled = self.select(Some(&name));
            }
            self.microstep(&enabled);
        }
        Ok(())
    }

    /// SCXML exitInterpreter: leave every active state, running its exit content and stopping its
    /// invocations, so an ended session is in no state. An invoked child that leaves its
    /// top-level final state sends `done.invoke` to its parent (`send_done_event`).
    fn exit_interpreter(&mut self) {
        let chart = self.chart;
        // Every state is left, so an ended session is in none (SCXML Appendix D).
        for i in self.active.clone().into_iter().rev() {
            let node = chart.node(i);
            self.run_blocks(&node.on_exit);
            self.cancel_invocations(i);
            self.active.remove(&i);
            if node.kind == Kind::Final && node.parent == Some(ROOT) {
                self.send_done_event(i);
            }
        }
        self.run_blocks(&chart.node(ROOT).on_exit);
        self.mem.running = false;
        self.effects.push(Effect::EndSession { session: self.mem.session_id.clone() });
    }

    // ---- Selecting transitions -------------------------------------------

    /// Enabled transitions for an event name, or eventless ones for `None`.
    fn select(&mut self, event: Option<&str>) -> Vec<Enabled<'a>> {
        let chart = self.chart;
        let mut enabled: Vec<Enabled<'a>> = Vec::new();
        let atomic: Vec<usize> =
            self.active.iter().copied().filter(|&i| chart.is_atomic(i)).collect();
        for leaf in atomic {
            let found = std::iter::once(leaf).chain(chart.ancestors(leaf, None)).find_map(|s| {
                chart.node(s).transitions.iter().find_map(|t| {
                    let matches = match (&t.event, event) {
                        (None, None) => true,
                        (Some(d), Some(name)) => event_matches(d, name),
                        _ => false,
                    };
                    (matches && self.guard(t)).then_some(Enabled { source: s, t })
                })
            });
            if let Some(e) = found {
                // Two regions can select the same ancestor transition.
                if !enabled.iter().any(|x| std::ptr::eq(x.t, e.t)) {
                    enabled.push(e);
                }
            }
        }
        self.remove_conflicts(enabled)
    }

    fn guard(&mut self, t: &Trans) -> bool {
        t.cond.as_ref().is_none_or(|c| self.holds(c))
    }

    /// A condition that fails counts as false and raises an error (W3C 5.9.1).
    fn holds(&mut self, cond: &Expr) -> bool {
        match self.eval(cond) {
            Ok(v) => self.machine.execution_model.truthy(&v),
            Err(e) => {
                self.raise_error(e);
                false
            }
        }
    }

    /// Drop transitions whose exit sets overlap: a descendant's transition beats
    /// its ancestor's, otherwise the earlier one wins.
    fn remove_conflicts(&self, enabled: Vec<Enabled<'a>>) -> Vec<Enabled<'a>> {
        if enabled.len() < 2 {
            return enabled;
        }
        // An exit set is the active part of a domain's subtree. Subtrees are nested
        // or disjoint, so two exit sets overlap exactly when one domain contains the
        // other and the inner one has active descendants.
        let overlap = |a: usize, b: usize| {
            let inner = a.max(b);
            let outer = a.min(b);
            (inner == outer || self.chart.is_descendant(inner, outer))
                && self.chart.descendants_in(&self.active, inner).next().is_some()
        };
        let mut kept: Vec<(Enabled<'a>, Option<usize>)> = Vec::new();
        for e in enabled {
            let domain = self.domain(e);
            let conflicts = |other: &Option<usize>| match (domain, *other) {
                (Some(a), Some(b)) => overlap(a, b),
                _ => false,
            };
            let preempted = kept
                .iter()
                .any(|(k, d)| conflicts(d) && !self.chart.is_descendant(e.source, k.source));
            if !preempted {
                kept.retain(|(_, d)| !conflicts(d));
                kept.push((e, domain));
            }
        }
        kept.into_iter().map(|(e, _)| e).collect()
    }

    /// Targets with history states replaced by what they stand for.
    fn effective_targets(&self, t: &Trans) -> BTreeSet<usize> {
        let mut out = BTreeSet::new();
        for &target in &t.targets {
            if !self.chart.is_history(target) {
                out.insert(target);
            } else if let Some(recorded) = self.history.get(&target) {
                out.extend(recorded);
            } else {
                out.extend(self.effective_targets(&self.chart.node(target).transitions[0]));
            }
        }
        out
    }

    /// The state whose descendants are exited and entered, or `None` for a
    /// transition without targets.
    fn domain(&self, e: Enabled<'_>) -> Option<usize> {
        let chart = self.chart;
        let targets = self.effective_targets(e.t);
        if targets.is_empty() {
            return None;
        }
        let contains_all = |a: usize| targets.iter().all(|&t| chart.is_descendant(t, a));
        if e.t.internal && chart.is_compound(e.source) && contains_all(e.source) {
            return Some(e.source);
        }
        Some(
            chart
                .ancestors(e.source, None)
                .find(|&a| chart.is_compound(a) && contains_all(a))
                .unwrap_or(ROOT),
        )
    }

    // ---- Microstep -------------------------------------------------------

    fn microstep(&mut self, enabled: &[Enabled<'a>]) {
        if enabled.is_empty() {
            return;
        }
        self.exit_states(enabled);
        // States selected these transitions in their own order, but the content runs in
        // document order (W3C 3.13). Of two transitions written before the same state,
        // the deeper one comes first.
        let mut in_order = enabled.to_vec();
        in_order.sort_by_key(|e| (e.t.before, Reverse(e.source)));
        for e in in_order {
            self.run_items(&e.t.content);
        }
        self.enter_states(enabled);
    }

    fn exit_states(&mut self, enabled: &[Enabled<'a>]) {
        let chart = self.chart;
        let exiting: BTreeSet<usize> = enabled
            .iter()
            .filter_map(|&e| self.domain(e))
            .flat_map(|d| chart.descendants_in(&self.active, d))
            .collect();
        for &i in &exiting {
            for &h in &chart.node(i).histories {
                let deep = chart.node(h).kind == Kind::DeepHistory;
                let states =
                    chart
                        .descendants_in(&self.active, i)
                        .filter(|&s| {
                            if deep {
                                chart.is_atomic(s)
                            } else {
                                chart.node(s).parent == Some(i)
                            }
                        })
                        .collect();
                self.history.insert(h, states);
            }
        }
        for &i in exiting.iter().rev() {
            self.run_blocks(&chart.node(i).on_exit);
            self.cancel_invocations(i);
            self.to_invoke.remove(&i);
            self.active.remove(&i);
        }
    }

    fn enter_states(&mut self, enabled: &[Enabled<'a>]) {
        let chart = self.chart;
        let mut set = EntrySet::default();
        for &e in enabled {
            for &t in &e.t.targets {
                self.add_descendants(t, &mut set);
            }
            if let Some(domain) = self.domain(e) {
                for t in self.effective_targets(e.t) {
                    self.add_ancestors(t, domain, &mut set);
                }
            }
        }
        for i in set.states {
            let node = chart.node(i);
            self.active.insert(i);
            self.to_invoke.insert(i);
            self.initialize_data(i);
            self.run_blocks(&node.on_entry);
            if set.default_entry.contains(&i) {
                self.run_items(&node.initial.content);
            }
            if let Some(content) = set.history_content.get(&i) {
                self.run_items(content);
            }
            if node.kind == Kind::Final {
                self.entered_final(i);
            }
        }
    }

    fn entered_final(&mut self, i: usize) {
        let chart = self.chart;
        let parent = chart.node(i).parent.unwrap_or(ROOT);
        if parent == ROOT {
            self.mem.running = false;
            return;
        }
        let data = self.done_data(i);
        self.raise_done(parent, data);
        if let Some(grandparent) = chart.node(parent).parent {
            if chart.is_parallel(grandparent) && self.in_final_state(grandparent) {
                self.raise_done(grandparent, Value::Null);
            }
        }
    }

    fn raise_done(&mut self, state: usize, data: Value) {
        let name = format!("done.state.{}", self.chart.node(state).id);
        self.internal.push_back(Event::new(name).with_data(data).with_kind(EventKind::Internal));
    }

    fn in_final_state(&self, i: usize) -> bool {
        let mut children = self.chart.node(i).children.iter();
        if self.chart.is_parallel(i) {
            children.all(|&c| self.in_final_state(c))
        } else {
            children.any(|c| self.active.contains(c) && self.chart.node(*c).kind == Kind::Final)
        }
    }

    fn add_descendants(&self, i: usize, set: &mut EntrySet<'a>) {
        let chart = self.chart;
        let node = chart.node(i);
        if chart.is_history(i) {
            let parent = node.parent.unwrap_or(ROOT);
            match self.history.get(&i) {
                Some(recorded) => {
                    self.add_targets(recorded.iter().copied(), parent, set);
                }
                None => {
                    let default = &node.transitions[0];
                    set.history_content.insert(parent, &default.content);
                    self.add_targets(default.targets.iter().copied(), parent, set);
                }
            }
            return;
        }
        set.states.insert(i);
        if chart.is_compound(i) {
            set.default_entry.insert(i);
            self.add_targets(node.initial.targets.iter().copied(), i, set);
        } else if chart.is_parallel(i) {
            self.add_regions(i, set);
        }
    }

    fn add_targets(
        &self,
        targets: impl Iterator<Item = usize> + Clone,
        scope: usize,
        set: &mut EntrySet<'a>,
    ) {
        for t in targets.clone() {
            self.add_descendants(t, set);
        }
        for t in targets {
            self.add_ancestors(t, scope, set);
        }
    }

    fn add_ancestors(&self, i: usize, stop: usize, set: &mut EntrySet<'a>) {
        for a in self.chart.ancestors(i, Some(stop)) {
            set.states.insert(a);
            if self.chart.is_parallel(a) {
                self.add_regions(a, set);
            }
        }
    }

    /// Enter each region of a parallel state that has nothing to enter yet.
    fn add_regions(&self, parallel: usize, set: &mut EntrySet<'a>) {
        for &c in &self.chart.node(parallel).children {
            if self.chart.descendants_in(&set.states, c).next().is_none() {
                self.add_descendants(c, set);
            }
        }
    }

    // ---- Data ------------------------------------------------------------

    fn eval(&self, e: &Expr) -> std::result::Result<Value, ExecError> {
        self.with_context(|ctx| e.eval(ctx, &*self.machine.execution_model))
    }

    fn with_context<T>(&self, f: impl FnOnce(&Context<'_>) -> T) -> T {
        let data = self.machine.data_model.view(&self.mem.data);
        f(&Context {
            chart: self.chart,
            data: &data,
            event: self.event.as_ref(),
            active: &self.active,
            session_id: &self.mem.session_id,
        })
    }

    fn apply(&mut self, op: &Op) -> std::result::Result<(), ExecError> {
        if op.location().starts_with('_') {
            return Err(ExecError::new(format!("{:?} is read-only", op.location())));
        }
        if let Op::Assign(location, value) = op {
            let room = MAX_DEPTH.saturating_sub(location.matches(['.', '[']).count());
            if too_deep(value, room) {
                return Err(ExecError::new(format!(
                    "{location:?}: data may be nested at most {MAX_DEPTH} levels deep"
                )));
            }
        }
        self.machine.data_model.apply(&mut self.mem.data, op)
    }

    /// Give a state's data its initial values, once per session.
    fn initialize_data(&mut self, i: usize) {
        let data = &self.chart.node(i).data;
        if data.is_empty() || !self.initialized.insert(i) {
            return;
        }
        for (location, value) in data {
            if self.mem.given.contains(root_key(location)) {
                continue; // the parent's <param> or the start data wins
            }
            let result =
                self.eval(value).and_then(|v| self.apply(&Op::Assign(location.clone(), v)));
            if let Err(e) = result {
                // The location still exists, without a value.
                if is_identifier(location) {
                    self.mem.data.insert(location.clone(), Value::Null);
                }
                self.raise_error(e);
            }
        }
    }

    fn done_data(&mut self, i: usize) -> Value {
        let Some(payload) = &self.chart.node(i).done_data else { return Value::Null };
        self.payload(payload).unwrap_or_else(|e| {
            self.raise_error(e);
            Value::Null
        })
    }

    fn payload(&mut self, p: &Payload) -> std::result::Result<Value, ExecError> {
        let value = self.payload_value(p)?;
        if too_deep(&value, MAX_DEPTH) {
            return Err(ExecError::new(format!(
                "event data may be nested at most {MAX_DEPTH} levels deep"
            )));
        }
        Ok(value)
    }

    fn payload_value(&mut self, p: &Payload) -> std::result::Result<Value, ExecError> {
        if let Some(content) = &p.content {
            return self.eval(content);
        }
        if p.namelist.is_empty() && p.params.is_empty() {
            return Ok(Value::Null);
        }
        let mut out = Map::new();
        for name in &p.namelist {
            let v = self
                .machine
                .data_model
                .get(&self.mem.data, name)
                .ok_or_else(|| ExecError::new(format!("namelist: {name:?} is not declared")))?;
            out.insert(name.clone(), v);
        }
        for (name, value) in &p.params {
            // A failing param is reported and left out; the rest still go.
            match self.eval(value) {
                Ok(v) => {
                    out.insert(name.clone(), v);
                }
                Err(e) => self.raise_error(e),
            }
        }
        // With every param left out there is no data, rather than an empty object.
        Ok(if out.is_empty() { Value::Null } else { Value::Object(out) })
    }

    // ---- Executable content ----------------------------------------------

    fn raise_error(&mut self, e: ExecError) {
        let mut event = Event::new("error.execution")
            .with_data(json!({ "message": e.message }))
            .with_kind(EventKind::Platform);
        event.send_id = e.send_id;
        self.internal.push_back(event);
    }

    fn run_blocks(&mut self, blocks: &[Vec<Action>]) {
        for b in blocks {
            self.run_items(b);
        }
    }

    fn run_items(&mut self, items: &[Action]) -> Flow {
        for item in items {
            match self.execute(item) {
                Ok(Flow::Continue) => {}
                Ok(Flow::Abort) => return Flow::Abort,
                Err(e) => {
                    self.raise_error(e);
                    if !self.machine.continue_after_error {
                        return Flow::Abort;
                    }
                }
            }
        }
        Flow::Continue
    }

    fn execute(&mut self, action: &Action) -> std::result::Result<Flow, ExecError> {
        match action {
            Action::Script(f) => {
                for op in self.with_context(|c| f(c))? {
                    self.apply(&op)?;
                }
            }
            Action::ScriptSource(s) => {
                match self.with_context(|c| self.machine.execution_model.run_script(s, c)) {
                    Ok(ops) => {
                        for op in ops {
                            self.apply(&op)?;
                        }
                    }
                    Err(mut e) => {
                        for op in std::mem::take(&mut e.done) {
                            self.apply(&op)?;
                        }
                        return Err(e);
                    }
                }
            }
            Action::Assign { location, value } => {
                let root = root_key(location);
                if !root.starts_with('_') && !self.mem.data.contains_key(root) {
                    return Err(ExecError::new(format!("{location:?} is not declared")));
                }
                let v = self.eval(value)?;
                self.apply(&Op::Assign(location.clone(), v))?;
            }
            Action::Raise { event, data } => {
                let data = data.as_ref().map_or(Ok(Value::Null), |d| self.eval(d))?;
                self.internal.push_back(
                    Event::new(event.as_str()).with_data(data).with_kind(EventKind::Internal),
                );
            }
            Action::Log { label, value } => {
                let value = self.eval(value)?;
                self.effects.push(Effect::Log {
                    session: self.mem.session_id.clone(),
                    label: label.clone(),
                    value,
                });
            }
            Action::Send(s) => {
                let send_id = match (&s.id, &s.id_location) {
                    (Some(id), _) => Some(id.clone()),
                    (None, Some(location)) => {
                        let id = format!("send-{}", self.next_id());
                        self.apply(&Op::assign(location.as_str(), id.as_str()))?;
                        Some(id)
                    }
                    (None, None) => None,
                };
                self.send(s, send_id.clone()).map_err(|mut e| {
                    e.send_id = send_id;
                    e
                })?;
            }
            Action::Cancel(id) => match self.eval(id)? {
                Value::String(send_id) => self
                    .effects
                    .push(Effect::Cancel { session: self.mem.session_id.clone(), send_id }),
                other => return Err(ExecError::new(format!("cancel: invalid send id {other}"))),
            },
            Action::If(branches) => {
                for (cond, content) in branches {
                    if cond.as_ref().is_none_or(|c| self.holds(c)) {
                        return Ok(self.run_items(content));
                    }
                }
            }
            Action::Foreach { array, item, index, content } => {
                let Value::Array(elements) = self.eval(array)? else {
                    return Err(ExecError::new("foreach: not an array"));
                };
                for name in std::iter::once(item).chain(index) {
                    if !is_identifier(name) {
                        return Err(ExecError::new(format!("foreach: invalid name {name:?}")));
                    }
                }
                // SCXML declares the loop variables even when the array is empty.
                for name in std::iter::once(item).chain(index) {
                    if !self.mem.data.contains_key(name) {
                        self.apply(&Op::assign(name.as_str(), Value::Null))?;
                    }
                }
                for (k, element) in elements.into_iter().enumerate() {
                    self.apply(&Op::assign(item.as_str(), element))?;
                    if let Some(index) = index {
                        self.apply(&Op::assign(index.as_str(), k))?;
                    }
                    if self.run_items(content) == Flow::Abort {
                        return Ok(Flow::Abort);
                    }
                }
            }
        }
        Ok(Flow::Continue)
    }

    fn next_id(&mut self) -> u64 {
        // Wraps rather than panics on a counter read from stored memory.
        self.mem.next_id = self.mem.next_id.wrapping_add(1);
        self.mem.next_id
    }

    fn send(
        &mut self,
        s: &SendSpec,
        send_id: Option<String>,
    ) -> std::result::Result<(), ExecError> {
        let name = match s.event.as_ref().map(|e| self.eval(e)).transpose()? {
            Some(Value::String(n)) if !n.is_empty() => n,
            other => return Err(ExecError::new(format!("send: invalid event name {other:?}"))),
        };
        if let Some(kind) = &s.kind {
            let kind = self.eval(kind)?;
            if !matches!(kind.as_str(), Some("" | "scxml" | SCXML_PROCESSOR)) {
                return Err(ExecError::new(format!("send: unsupported type {kind}")));
            }
        }
        let delay_ms = match &s.delay {
            Some(d) => parse_delay(&self.eval(d)?)?,
            None => 0,
        };
        let target = match s.target.as_ref().map(|t| self.eval(t)).transpose()? {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(t)) => t,
            Some(other) => return Err(ExecError::new(format!("send: invalid target {other}"))),
        };
        let mut event = Event::new(name).with_data(self.payload(&s.payload)?);
        event.send_id = send_id;
        event.origin_type = Some(SCXML_PROCESSOR.into());

        if target == "#_internal" {
            if delay_ms > 0 {
                return Err(ExecError::new("send: #_internal cannot be delayed"));
            }
            self.internal.push_back(event.with_kind(EventKind::Internal));
            return Ok(());
        }
        let session = self.mem.session_id.clone();
        let Some(target) = self.resolve_target(&target)? else {
            // Unreachable, as opposed to malformed: the block carries on.
            let mut error = Event::new("error.communication")
                .with_data(json!({ "message": format!("send: cannot reach {target:?}") }))
                .with_kind(EventKind::Platform);
            error.send_id = event.send_id;
            self.internal.push_back(error);
            return Ok(());
        };
        event.origin = Some(format!("#_scxml_{session}"));
        if self.mem.parent_session.as_ref() == Some(&target) {
            event.invoke_id = self.mem.invoke_id.clone();
        }
        self.effects.push(Effect::Send(SendRequest { event, source: session, target, delay_ms }));
        Ok(())
    }

    /// Turn a send target into a session id. `Ok(None)` means it is unreachable.
    fn resolve_target(&self, target: &str) -> std::result::Result<Option<String>, ExecError> {
        let mem = &self.mem;
        if target.is_empty() {
            return Ok(Some(mem.session_id.clone()));
        }
        if target == "#_parent" {
            return Ok(mem.parent_session.clone());
        }
        let child = |id: &str| mem.child(id).map(|c| c.session_id.clone());
        let known = |id: &str| {
            let children = mem.invocations.values().filter_map(|i| i.child.as_ref());
            std::iter::once(&mem.session_id)
                .chain(&mem.parent_session)
                .chain(children.map(|c| &c.memory.session_id))
                .find(|s| *s == id)
                .cloned()
        };
        if let Some(id) = target.strip_prefix("#_scxml_") {
            return Ok(known(id));
        }
        if let Some(id) = target.strip_prefix("#_") {
            return Ok(child(id));
        }
        match known(target) {
            Some(id) => Ok(Some(id)),
            None => Err(ExecError::new(format!("send: invalid target {target:?}"))),
        }
    }

    // ---- Invocations -----------------------------------------------------

    /// The outer result is fatal; the inner one becomes `error.execution`.
    fn start_invocation(
        &mut self,
        state: usize,
        index: usize,
        spec: &Invoke,
    ) -> Result<std::result::Result<(), ExecError>> {
        // The invocation's arguments are evaluated first, so a failure starts nothing.
        let mut prepare = || -> std::result::Result<_, ExecError> {
            let kind = match spec.kind.as_ref().map(|k| self.eval(k)).transpose()? {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(k)) => k,
                Some(other) => return Err(ExecError::new(format!("invoke: bad type {other}"))),
            };
            let src = match &spec.source {
                InvokeSource::Chart(_) => Value::Null,
                InvokeSource::Src(e) | InvokeSource::Document(e) => self.eval(e)?,
            };
            let errors = self.internal.len();
            let params = self.payload(&spec.payload)?;
            if self.internal.len() > errors {
                // `payload` reported a failing param; that cancels the invocation.
                return Ok(None);
            }
            Ok(Some((kind, src, params)))
        };
        let (kind, src, params) = match prepare() {
            Ok(Some(p)) => p,
            Ok(None) => return Ok(Ok(())),
            Err(e) => return Ok(Err(e)),
        };
        let state_id = &self.chart.node(state).id;
        let invoke_id = match &spec.id {
            Some(id) => id.clone(),
            None => format!("{state_id}.{}", self.next_id()),
        };
        if self.mem.invocations.contains_key(&invoke_id) {
            return Ok(Err(ExecError::new(format!("invoke: {invoke_id:?} is already active"))));
        }
        if let Some(location) = &spec.id_location {
            if let Err(e) = self.apply(&Op::assign(location.as_str(), invoke_id.as_str())) {
                return Ok(Err(e));
            }
        }
        let invocation = |child| Invocation { state: state_id.clone(), index, child, done: false };

        if self.machine.host_invocations.contains(&kind) {
            self.mem.cancelled.retain(|x| *x != invoke_id); // a new instance
            self.mem.invocations.insert(invoke_id.clone(), invocation(None));
            self.effects.push(Effect::StartInvocation {
                session: self.mem.session_id.clone(),
                invoke_id,
                kind,
                src,
                params,
            });
            return Ok(Ok(()));
        }
        let scxml = kind.trim_end_matches('/');
        if !matches!(
            scxml,
            "" | "scxml" | "statechart" | "http://www.w3.org/TR/scxml" | SCXML_PROCESSOR
        ) {
            return Ok(Err(ExecError::new(format!("invoke: unsupported type {kind:?}"))));
        }
        if self.mem.depth >= MAX_INVOKE_DEPTH {
            return Ok(Err(ExecError::new("invoke: nested too deeply")));
        }
        let chart_ref = match (&spec.source, src) {
            (InvokeSource::Chart(_), _) => ChildChart::Inline,
            (InvokeSource::Src(_), Value::String(s)) => ChildChart::Src(s),
            (InvokeSource::Document(_), Value::String(s)) => ChildChart::Document(s),
            (_, other) => return Ok(Err(ExecError::new(format!("invoke: bad source {other}")))),
        };
        let chart = match self.child_chart(&chart_ref, spec) {
            Ok(c) => c,
            Err(message) => {
                let error = Event::new("error.communication")
                    .with_data(json!({ "message": message }))
                    .with_kind(EventKind::Platform);
                self.internal.push_back(error);
                return Ok(Ok(()));
            }
        };
        let memory = WorkingMemory {
            session_id: format!("{}/{invoke_id}", self.mem.session_id),
            parent_session: Some(self.mem.session_id.clone()),
            invoke_id: Some(invoke_id.clone()),
            depth: self.mem.depth + 1,
            running: true,
            configuration: BTreeSet::new(),
            data: Data::new(),
            history: BTreeMap::new(),
            data_initialized: BTreeSet::new(),
            given: BTreeSet::new(),
            cancelled: Vec::new(),
            invocations: BTreeMap::new(),
            next_id: 0,
        };
        let mut run = Run::new(self.machine, &chart, memory)?;
        run.start(match params {
            Value::Object(m) => m,
            _ => Data::new(),
        })?;
        let step = run.finish();
        let child = Child { chart: chart_ref, memory: Box::new(step.memory) };
        self.mem.cancelled.retain(|x| *x != invoke_id); // a new instance
        self.mem.invocations.insert(invoke_id.clone(), invocation(Some(child)));
        self.effects.extend(step.effects);
        self.report_if_done(&invoke_id);
        Ok(Ok(()))
    }

    fn child_chart(
        &self,
        chart: &ChildChart,
        spec: &Invoke,
    ) -> std::result::Result<Arc<Chart>, String> {
        match (chart, &spec.source) {
            (ChildChart::Inline, InvokeSource::Chart(c)) => Ok(c.clone()),
            (ChildChart::Inline, _) => Err("the invoke element no longer has a chart".into()),
            (ChildChart::Src(src), _) => self.machine.load_chart(src),
            (ChildChart::Document(text), _) => parse_document(text),
        }
    }

    /// Run `f` on a live child, then fold its memory and effects back in.
    fn with_child(
        &mut self,
        invoke_id: &str,
        f: impl FnOnce(&mut Run<'_>) -> Result<()>,
    ) -> Result<Vec<Effect>> {
        let Some(inv) = self.mem.invocations.get(invoke_id) else { return Ok(Vec::new()) };
        let Some(child) = &inv.child else { return Ok(Vec::new()) };
        let chart = invoke_spec(self.chart, inv)
            .ok_or_else(|| "the chart no longer has this invoke element".to_string())
            .and_then(|spec| self.child_chart(&child.chart, spec))
            .map_err(|message| EngineError::ChildChart { invoke_id: invoke_id.into(), message })?;
        let mut run = Run::new(self.machine, &chart, (*child.memory).clone())?;
        f(&mut run)?;
        let step = run.finish();
        if let Some(child) =
            self.mem.invocations.get_mut(invoke_id).and_then(|inv| inv.child.as_mut())
        {
            *child.memory = step.memory;
        }
        Ok(step.effects)
    }

    fn step_child(&mut self, invoke_id: &str, target: &str, event: Event) -> Result<()> {
        let effects = self.with_child(invoke_id, |run| run.deliver(target, event))?;
        self.effects.extend(effects);
        self.report_if_done(invoke_id);
        Ok(())
    }

    /// Mark a child done once it has finished. Its `done.invoke` was sent by the child itself, as
    /// it left its top-level final state (`send_done_event`).
    fn report_if_done(&mut self, invoke_id: &str) {
        let Some(inv) = self.mem.invocations.get_mut(invoke_id) else { return };
        if inv.child.as_ref().is_some_and(|child| !child.memory.running) {
            inv.done = true;
        }
    }

    /// `done.invoke.<id>` to the parent of an invoked child, with the `<donedata>` of the
    /// top-level final state `i` that it is leaving (SCXML returnDoneEvent; fulcrologic/statecharts'
    /// `send-done-event!`). A session with no parent sends nothing.
    fn send_done_event(&mut self, i: usize) {
        let (Some(parent), Some(invoke_id)) =
            (self.mem.parent_session.clone(), self.mem.invoke_id.clone())
        else {
            return;
        };
        let event = Event::done_invoke(&invoke_id, self.done_data(i));
        self.effects.push(Effect::Send(SendRequest {
            event,
            source: self.mem.session_id.clone(),
            target: parent,
            delay_ms: 0,
        }));
    }

    fn cancel_invocations(&mut self, state: usize) {
        let state_id = &self.chart.node(state).id;
        let ids: Vec<String> = self
            .mem
            .invocations
            .iter()
            .filter(|(_, inv)| inv.state == *state_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            let inv = &self.mem.invocations[&id];
            if !inv.done {
                self.mem.cancelled.retain(|x| *x != id);
                self.mem.cancelled.push(id.clone());
                if self.mem.cancelled.len() > CANCELLED_KEPT {
                    self.mem.cancelled.remove(0);
                }
                if inv.child.is_some() {
                    // A chart that fails to load has nothing left to clean up.
                    let effects = self
                        .with_child(&id, |run| {
                            run.exit_interpreter();
                            Ok(())
                        })
                        .unwrap_or_default();
                    // SCXML: ignore what a cancelled session sends to its parent.
                    self.effects.extend(effects.into_iter().filter(
                        |e| !matches!(e, Effect::Send(r) if r.target == self.mem.session_id),
                    ));
                } else {
                    self.effects.push(Effect::StopInvocation {
                        session: self.mem.session_id.clone(),
                        invoke_id: id.clone(),
                    });
                }
            }
            self.mem.invocations.remove(&id);
        }
    }
}

/// How many cancelled invocations a session remembers, to ignore what they still had in the
/// queue. Such events come soon after the cancel, so a few are enough.
const CANCELLED_KEPT: usize = 16;

/// Deepest nesting that data may have. Stored memory and events are JSON, which serde_json
/// reads only up to 128 levels deep; the rest is room for the documents around the data.
const MAX_DEPTH: usize = 100;

/// Whether `v` is nested more than `room` levels deep. Recursion stops at `room`.
fn too_deep(v: &Value, room: usize) -> bool {
    match v {
        Value::Array(a) => room == 0 || a.iter().any(|x| too_deep(x, room - 1)),
        Value::Object(m) => room == 0 || m.values().any(|x| too_deep(x, room - 1)),
        _ => false,
    }
}

/// The element that started an invocation, if the chart still has it.
fn invoke_spec<'a>(chart: &'a Chart, inv: &Invocation) -> Option<&'a Invoke> {
    chart.node(chart.index_of(&inv.state)?).invokes.get(inv.index)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rule: W3C SCXML 6.2.2 (CSS2 time values); src/machine.rs, parse_delay: "s" and "ms" values,
    ///   with spaces, a number (ms) and null (0) MUST parse; words, negative values, arrays and
    ///   "inf" MUST be errors.
    /// Given: "1s", ".5s", "1.5s", "100ms", " 2 s ", 250, null; and "soon", "-1s", -5, [1], "inf".
    /// When: parse_delay reads each.
    /// Then: 1000, 500, 1500, 100, 2000, 250, 0; and an error for each of the rest.
    /// Kind: standard
    /// Catches: units misread, or negative and infinite delays accepted.
    #[test]
    fn delays() {
        for (v, ms) in [
            (json!("1s"), 1000),
            (json!(".5s"), 500),
            (json!("1.5s"), 1500),
            (json!("100ms"), 100),
            (json!(" 2 s "), 2000),
            (json!(250), 250),
            (Value::Null, 0),
        ] {
            assert_eq!(parse_delay(&v).unwrap(), ms, "{v}");
        }
        for v in [json!("soon"), json!("-1s"), json!(-5), json!([1]), json!("inf")] {
            assert!(parse_delay(&v).is_err(), "{v}");
        }
    }
}
