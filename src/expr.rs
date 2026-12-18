//! Expressions, executable content and the context they run in.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use crate::chart::Chart;
use crate::data::{get_path, Data, Op};
use crate::event::{Event, SCXML_PROCESSOR};

/// A failure in a guard, expression or action. The engine turns it into an
/// `error.execution` event; it never escapes to the caller.
#[derive(Clone, Debug, PartialEq)]
pub struct ExecError {
    /// Human-readable cause, available as `_event.data.message`.
    pub message: String,
    pub(crate) send_id: Option<String>,
    pub(crate) done: Vec<Op>,
}

impl ExecError {
    /// Build an error from a message.
    pub fn new(message: impl Into<String>) -> Self {
        ExecError { message: message.into(), send_id: None, done: Vec::new() }
    }

    /// Changes that a script made before it failed. They take effect, as the statements
    /// before a failing one do in JavaScript.
    pub fn with_done(mut self, done: Vec<Op>) -> Self {
        self.done = done;
        self
    }
}

impl fmt::Display for ExecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ExecError {}

impl From<&str> for ExecError {
    fn from(m: &str) -> Self {
        ExecError::new(m)
    }
}

impl From<String> for ExecError {
    fn from(m: String) -> Self {
        ExecError::new(m)
    }
}

/// What a guard or action can see.
#[derive(Clone, Copy)]
pub struct Context<'a> {
    pub(crate) chart: &'a Chart,
    pub(crate) data: &'a Data,
    pub(crate) event: Option<&'a Event>,
    pub(crate) active: &'a BTreeSet<usize>,
    pub(crate) session_id: &'a str,
}

impl<'a> Context<'a> {
    /// The whole data model.
    pub fn data(&self) -> &'a Data {
        self.data
    }

    /// Look up a path such as `user.name`.
    pub fn get(&self, path: &str) -> Option<&'a Value> {
        get_path(self.data, path)
    }

    /// Look up an integer.
    pub fn get_i64(&self, path: &str) -> Option<i64> {
        self.get(path)?.as_i64()
    }

    /// Look up a number.
    pub fn get_f64(&self, path: &str) -> Option<f64> {
        self.get(path)?.as_f64()
    }

    /// Look up a boolean.
    pub fn get_bool(&self, path: &str) -> Option<bool> {
        self.get(path)?.as_bool()
    }

    /// Look up a string.
    pub fn get_str(&self, path: &str) -> Option<&'a str> {
        self.get(path)?.as_str()
    }

    /// The event being processed, if any.
    pub fn event(&self) -> Option<&'a Event> {
        self.event
    }

    /// Look up a path inside the current event's data.
    pub fn event_data(&self, path: &str) -> Option<&'a Value> {
        get_path(self.event?.data.as_object()?, path)
    }

    /// Is the state active? This is SCXML's `In()` predicate.
    pub fn in_state(&self, id: &str) -> bool {
        self.chart.index_of(id).is_some_and(|i| self.active.contains(&i))
    }

    /// The running session's id.
    pub fn session_id(&self) -> &'a str {
        self.session_id
    }

    /// The chart's name.
    pub fn name(&self) -> &'a str {
        self.chart.name()
    }

    /// An SCXML system variable (`_event`, `_sessionid`, `_name`, `_ioprocessors`).
    pub fn system_variable(&self, name: &str) -> Option<Value> {
        Some(match name {
            "_event" => self.event.map_or(Value::Null, Event::to_value),
            "_sessionid" => self.session_id.into(),
            "_name" => self.name().into(),
            "_ioprocessors" => {
                json!({ SCXML_PROCESSOR: { "location": format!("#_scxml_{}", self.session_id) } })
            }
            _ => return None,
        })
    }
}

/// Evaluates expressions written as source text. Closures never reach this seam.
pub trait ExecutionModel: Send + Sync {
    /// Evaluate an expression.
    fn evaluate(&self, source: &str, ctx: &Context<'_>) -> Result<Value, ExecError>;

    /// Run statements and return the changes they make.
    fn run_script(&self, source: &str, _ctx: &Context<'_>) -> Result<Vec<Op>, ExecError> {
        Err(ExecError::new(format!("scripts are not supported: {source:?}")))
    }

    /// Convert a guard result to a boolean.
    fn truthy(&self, value: &Value) -> bool {
        match value {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
            Value::String(s) => !s.is_empty(),
            Value::Array(_) | Value::Object(_) => true,
        }
    }
}

/// An execution model that rejects source text: closures and literals only.
#[derive(Clone, Copy, Debug, Default)]
pub struct ClosuresOnly;

impl ExecutionModel for ClosuresOnly {
    fn evaluate(&self, source: &str, _ctx: &Context<'_>) -> Result<Value, ExecError> {
        Err(ExecError::new(format!("no execution model for source text: {source:?}")))
    }
}

type ExprFn = Arc<dyn Fn(&Context<'_>) -> Result<Value, ExecError> + Send + Sync>;
type ScriptFn = Arc<dyn Fn(&Context<'_>) -> Result<Vec<Op>, ExecError> + Send + Sync>;

/// A value computed when the chart runs.
#[derive(Clone)]
pub enum Expr {
    /// A literal.
    Value(Value),
    /// A Rust closure.
    Func(ExprFn),
    /// Text for the [`ExecutionModel`].
    Source(String),
}

impl Expr {
    pub(crate) fn eval(
        &self,
        ctx: &Context<'_>,
        model: &dyn ExecutionModel,
    ) -> Result<Value, ExecError> {
        match self {
            Expr::Value(v) => Ok(v.clone()),
            Expr::Func(f) => f(ctx),
            Expr::Source(s) => model.evaluate(s, ctx),
        }
    }
}

impl fmt::Debug for Expr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Expr::Value(v) => write!(f, "Value({v})"),
            Expr::Func(_) => f.write_str("Func(..)"),
            Expr::Source(s) => write!(f, "Source({s:?})"),
        }
    }
}

macro_rules! literal_exprs {
    ($($t:ty),*) => {$(
        impl From<$t> for Expr {
            fn from(v: $t) -> Self { Expr::Value(v.into()) }
        }
    )*};
}
literal_exprs!(Value, bool, i32, i64, u32, u64, usize, f64, &str, String, Vec<Value>);

impl From<Duration> for Expr {
    fn from(d: Duration) -> Self {
        Expr::Value(u64::try_from(d.as_millis()).unwrap_or(u64::MAX).into())
    }
}

/// An expression computed by a closure.
pub fn expr<T, F>(f: F) -> Expr
where
    T: Into<Value>,
    F: Fn(&Context<'_>) -> T + Send + Sync + 'static,
{
    Expr::Func(Arc::new(move |c| Ok(f(c).into())))
}

/// An expression computed by a closure that can fail with `error.execution`.
pub fn try_expr<T, F>(f: F) -> Expr
where
    T: Into<Value>,
    F: Fn(&Context<'_>) -> Result<T, ExecError> + Send + Sync + 'static,
{
    Expr::Func(Arc::new(move |c| f(c).map(Into::into)))
}

/// An expression written as text for the [`ExecutionModel`].
pub fn source(text: impl Into<String>) -> Expr {
    Expr::Source(text.into())
}

/// What a script closure may return: nothing, one [`Op`], several, or a `Result`.
pub trait IntoOps {
    /// Convert to a list of operations.
    fn into_ops(self) -> Result<Vec<Op>, ExecError>;
}

impl IntoOps for () {
    fn into_ops(self) -> Result<Vec<Op>, ExecError> {
        Ok(Vec::new())
    }
}
impl IntoOps for Op {
    fn into_ops(self) -> Result<Vec<Op>, ExecError> {
        Ok(vec![self])
    }
}
impl IntoOps for Vec<Op> {
    fn into_ops(self) -> Result<Vec<Op>, ExecError> {
        Ok(self)
    }
}
impl<const N: usize> IntoOps for [Op; N] {
    fn into_ops(self) -> Result<Vec<Op>, ExecError> {
        Ok(self.into())
    }
}
impl<T: IntoOps> IntoOps for Result<T, ExecError> {
    fn into_ops(self) -> Result<Vec<Op>, ExecError> {
        self.and_then(IntoOps::into_ops)
    }
}

/// Data attached to an event or invocation: either `content`, or an object built
/// from `namelist` and `params`.
#[derive(Clone, Debug, Default)]
pub struct Payload {
    pub(crate) content: Option<Expr>,
    pub(crate) namelist: Vec<String>,
    pub(crate) params: Vec<(String, Expr)>,
}

/// Send an event through the queue. Build one with [`send`].
#[derive(Clone, Debug)]
pub struct SendSpec {
    pub(crate) event: Option<Expr>,
    pub(crate) target: Option<Expr>,
    pub(crate) delay: Option<Expr>,
    pub(crate) id: Option<String>,
    pub(crate) id_location: Option<String>,
    pub(crate) kind: Option<Expr>,
    pub(crate) payload: Payload,
}

impl SendSpec {
    /// Where to send: `#_parent`, `#_internal`, `#_<invokeid>` or
    /// `#_scxml_<sessionid>`. Without a target the event comes back to this session.
    pub fn target(mut self, target: impl Into<Expr>) -> Self {
        self.target = Some(target.into());
        self
    }

    /// Wait before delivery: a `Duration`, milliseconds, or text like `"1.5s"`.
    pub fn delay(mut self, delay: impl Into<Expr>) -> Self {
        self.delay = Some(delay.into());
        self
    }

    /// An id that [`cancel`] can refer to.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Generate an id and store it at a data location.
    pub fn id_location(mut self, location: impl Into<String>) -> Self {
        self.id_location = Some(location.into());
        self
    }

    /// Use this expression as the event's data.
    pub fn data(mut self, data: impl Into<Expr>) -> Self {
        self.payload.content = Some(data.into());
        self
    }

    /// Add one named value to the event's data.
    pub fn param(mut self, name: impl Into<String>, value: impl Into<Expr>) -> Self {
        self.payload.params.push((name.into(), value.into()));
        self
    }

    /// Copy these data model locations into the event's data.
    pub fn namelist<S: Into<String>>(mut self, names: impl IntoIterator<Item = S>) -> Self {
        self.payload.namelist.extend(names.into_iter().map(Into::into));
        self
    }
}

/// One piece of executable content.
#[derive(Clone)]
#[non_exhaustive]
pub enum Action {
    /// Run a closure and apply the operations it returns.
    Script(ScriptFn),
    /// Run statements through the [`ExecutionModel`].
    ScriptSource(String),
    /// Set a declared location.
    Assign {
        /// Where to write.
        location: String,
        /// What to write.
        value: Expr,
    },
    /// Queue an internal event.
    Raise {
        /// Event name.
        event: String,
        /// Event data.
        data: Option<Expr>,
    },
    /// Emit a log record.
    Log {
        /// Optional label.
        label: Option<String>,
        /// What to log.
        value: Expr,
    },
    /// Send an event.
    Send(Box<SendSpec>),
    /// Cancel a delayed send by id.
    Cancel(Expr),
    /// Run the first branch whose condition holds. `None` is the `else` branch.
    If(Vec<(Option<Expr>, Vec<Action>)>),
    /// Run content once per array element.
    Foreach {
        /// Evaluates to an array.
        array: Expr,
        /// Location that receives the element.
        item: String,
        /// Location that receives the index.
        index: Option<String>,
        /// The body.
        content: Vec<Action>,
    },
}

impl fmt::Debug for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Action::Script(_) => f.write_str("Script(..)"),
            Action::ScriptSource(s) => write!(f, "ScriptSource({s:?})"),
            Action::Assign { location, value } => write!(f, "Assign({location} = {value:?})"),
            Action::Raise { event, .. } => write!(f, "Raise({event})"),
            Action::Log { label, value } => write!(f, "Log({label:?}, {value:?})"),
            Action::Send(s) => s.fmt(f),
            Action::Cancel(id) => write!(f, "Cancel({id:?})"),
            Action::If(b) => f.debug_tuple("If").field(b).finish(),
            Action::Foreach { array, item, content, .. } => {
                write!(f, "Foreach({item} in {array:?} {content:?})")
            }
        }
    }
}

impl From<SendSpec> for Action {
    fn from(s: SendSpec) -> Self {
        Action::Send(Box::new(s))
    }
}

/// Run a closure: `script(|c| Op::assign("n", c.get_i64("n").unwrap_or(0) + 1))`.
pub fn script<T, F>(f: F) -> Action
where
    T: IntoOps,
    F: Fn(&Context<'_>) -> T + Send + Sync + 'static,
{
    Action::Script(Arc::new(move |c| f(c).into_ops()))
}

/// Set a location that the data model already declares. Writing to an undeclared
/// location is an `error.execution`; use [`script`] to create new keys.
pub fn assign(location: impl Into<String>, value: impl Into<Expr>) -> Action {
    Action::Assign { location: location.into(), value: value.into() }
}

/// Queue an internal event.
pub fn raise(event: impl Into<String>) -> Action {
    Action::Raise { event: event.into(), data: None }
}

/// Queue an internal event with data.
pub fn raise_with(event: impl Into<String>, data: impl Into<Expr>) -> Action {
    Action::Raise { event: event.into(), data: Some(data.into()) }
}

/// Emit a log record.
pub fn log(label: impl Into<String>, value: impl Into<Expr>) -> Action {
    Action::Log { label: Some(label.into()), value: value.into() }
}

/// Start building a send. The event name may itself be an expression.
pub fn send(event: impl Into<Expr>) -> SendSpec {
    SendSpec {
        event: Some(event.into()),
        target: None,
        delay: None,
        id: None,
        id_location: None,
        kind: None,
        payload: Payload::default(),
    }
}

/// Cancel this session's delayed sends that have the given id.
pub fn cancel(id: impl Into<Expr>) -> Action {
    Action::Cancel(id.into())
}

/// Run `then` if the guard holds, otherwise `otherwise`.
pub fn if_else<F>(
    cond: F,
    then: impl IntoIterator<Item = Action>,
    otherwise: impl IntoIterator<Item = Action>,
) -> Action
where
    F: Fn(&Context<'_>) -> bool + Send + Sync + 'static,
{
    Action::If(vec![
        (Some(expr(cond)), then.into_iter().collect()),
        (None, otherwise.into_iter().collect()),
    ])
}

/// Run `content` once per element of `array`, with the element stored at `item`.
pub fn foreach(
    array: impl Into<Expr>,
    item: impl Into<String>,
    content: impl IntoIterator<Item = Action>,
) -> Action {
    Action::Foreach {
        array: array.into(),
        item: item.into(),
        index: None,
        content: content.into_iter().collect(),
    }
}

/// Anything accepted where executable content is expected.
pub trait IntoActions {
    /// Convert to a list of actions.
    fn into_actions(self) -> Vec<Action>;
}

impl IntoActions for Action {
    fn into_actions(self) -> Vec<Action> {
        vec![self]
    }
}
impl IntoActions for SendSpec {
    fn into_actions(self) -> Vec<Action> {
        vec![self.into()]
    }
}
impl IntoActions for Vec<Action> {
    fn into_actions(self) -> Vec<Action> {
        self
    }
}
impl<const N: usize> IntoActions for [Action; N] {
    fn into_actions(self) -> Vec<Action> {
        self.into()
    }
}
