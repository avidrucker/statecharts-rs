//! Sessions that live in a database, for charts that run for days and over restarts.
//!
//! A [`Runtime`] ties charts to a [`Store`]. Events wait in the store, and each
//! [`Runtime::tick`] delivers those that are due. One delivery is one transaction: it takes
//! the event out, and saves the new memory and whatever the chart sent. So a crash loses
//! nothing, and changes nothing twice.
//!
//! What holds for every store, also with several workers on one database:
//!
//! - A session's events are delivered one at a time, in the order in which they are due.
//!   Other sessions don't wait for it.
//! - A delivery that fails changes nothing. It is tried again after a growing delay, while the
//!   session's later events wait. After [`Runtime::max_attempts`] failures the event moves to
//!   [`Store::dead_letters`] and the session goes on.
//!
//! An action that fails is no failed delivery: the chart handles `error.execution` itself. A
//! delivery fails if the chart never settles, or if its stored memory no longer fits it.
//!
#![cfg_attr(
    feature = "sqlite",
    doc = r#"```
use statecharts::store::{Runtime, SqliteStore};
use statecharts::*;

let chart = statechart()
    .child(state("waiting").send_after("t", std::time::Duration::ZERO, "timeout").on("timeout", "late"))
    .child(state("late"))
    .build()?;
let mut runtime = Runtime::new(SqliteStore::in_memory()?).chart("order", Machine::new(chart));
runtime.start("order", StartOptions { session_id: Some("order-1".into()), ..Default::default() })?;
runtime.tick()?;
assert!(runtime.memory("order-1")?.unwrap().in_state("late"));
# Ok::<(), Box<dyn std::error::Error>>(())
```"#
)]

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use crate::event::Event;
use crate::machine::{Effect, EngineError, Machine, SendRequest, StartOptions, Step};
use crate::memory::WorkingMemory;
use crate::session::{Clock, SystemClock};

#[cfg(feature = "postgres")]
mod postgres;
#[cfg(feature = "sqlite")]
mod sqlite;

#[cfg(feature = "postgres")]
pub use self::postgres::PostgresStore;
#[cfg(feature = "sqlite")]
pub use self::sqlite::SqliteStore;

/// A problem with the database or with a request. Failures of a chart are not errors here: they
/// are retried, and end up in [`Store::dead_letters`].
#[derive(Debug)]
#[non_exhaustive]
pub enum StoreError {
    /// The database reported an error. The delivery at hand was undone.
    Database(Box<dyn std::error::Error + Send + Sync>),
    /// No chart has this name.
    UnknownChart(String),
    /// No session has this id.
    UnknownSession(String),
    /// A session has this id already.
    SessionExists(String),
    /// The session could not start.
    Engine(EngineError),
    /// Stored memory could not be read.
    Memory(serde_json::Error),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Database(e) => write!(f, "database: {e}"),
            StoreError::UnknownChart(n) => write!(f, "no chart is registered as {n:?}"),
            StoreError::UnknownSession(id) => write!(f, "there is no session {id:?}"),
            StoreError::SessionExists(id) => write!(f, "there is a session {id:?} already"),
            StoreError::Engine(e) => write!(f, "{e}"),
            StoreError::Memory(e) => write!(f, "stored memory is unreadable: {e}"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StoreError::Database(e) => Some(&**e),
            StoreError::Engine(e) => Some(e),
            StoreError::Memory(e) => Some(e),
            _ => None,
        }
    }
}

/// The result of a store operation.
pub type Result<T> = std::result::Result<T, StoreError>;

/// A stored session. Its memory is JSON.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredSession {
    /// The id.
    pub id: String,
    /// The name of its chart.
    pub chart: String,
    /// A [`WorkingMemory`] as JSON.
    pub memory: String,
}

/// An event that is being delivered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivery {
    /// The session that it belongs to.
    pub session: StoredSession,
    /// A [`SendRequest`] as JSON.
    pub request: String,
    /// How often its delivery has failed.
    pub attempts: u32,
}

/// A change to the events that wait for one session and its children.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// Add an event, due at this time in milliseconds.
    Push(u64, SendRequest),
    /// Remove what `session` sent with this id.
    Cancel {
        /// The sender: the session itself, or a child.
        session: String,
        /// The send id.
        send_id: String,
    },
    /// Remove everything for this session or child, and the delayed events that it sent.
    EndSession(String),
}

/// What became of a [`Delivery`].
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// Remove the event, save this memory, then make these changes in order.
    Done {
        /// The new memory as JSON, or `None` to keep it.
        memory: Option<String>,
        /// The changes.
        changes: Vec<Change>,
    },
    /// Keep the event, count the failure, and deliver nothing to the session before this time.
    Retry(u64),
    /// Move the event to the dead letters, with this error.
    Dead(String),
}

/// An event that could not be delivered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeadLetter {
    /// The session.
    pub session: String,
    /// A [`SendRequest`] as JSON.
    pub request: String,
    /// How often it was tried.
    pub attempts: u32,
    /// The last error.
    pub error: String,
    /// When it was given up, in milliseconds.
    pub at: u64,
}

/// Where sessions and their events are kept. Each method is one transaction.
pub trait Store {
    /// Add a session and its first events. Returns false if the id is taken.
    fn create(&mut self, session: &StoredSession, changes: &[Change]) -> Result<bool>;

    /// Read a session.
    fn load(&mut self, id: &str) -> Result<Option<StoredSession>>;

    /// Remove a session and its events. Its dead letters stay.
    fn remove(&mut self, id: &str) -> Result<()>;

    /// Add an event. Returns false if there is no such session.
    fn push(&mut self, session: &str, due_ms: u64, request: &SendRequest) -> Result<bool>;

    /// Pass the next event that is due to `decide`, and carry out its answer. Returns false if
    /// nothing is due. No other worker may deliver to the same session meanwhile. If `decide`
    /// panics, nothing changes.
    fn deliver(
        &mut self,
        now_ms: u64,
        decide: &mut dyn FnMut(&Delivery) -> Outcome,
    ) -> Result<bool>;

    /// When the next event can be delivered.
    fn next_due(&mut self) -> Result<Option<u64>>;

    /// The events that were given up, oldest first.
    fn dead_letters(&mut self) -> Result<Vec<DeadLetter>>;
}

type Observer = Box<dyn FnMut(&Effect)>;

/// Runs the sessions of a [`Store`].
pub struct Runtime<S> {
    store: S,
    machines: BTreeMap<String, Arc<Machine>>,
    clock: Box<dyn Clock>,
    observer: Option<Observer>,
    max_attempts: u32,
    backoff: Duration,
}

impl<S: fmt::Debug> fmt::Debug for Runtime<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let charts: Vec<_> = self.machines.keys().collect();
        f.debug_struct("Runtime")
            .field("store", &self.store)
            .field("charts", &charts)
            .finish_non_exhaustive()
    }
}

/// The longest delay between two attempts.
const MAX_BACKOFF: Duration = Duration::from_secs(3600);

impl<S: Store> Runtime<S> {
    /// A runtime without charts, on the system clock.
    pub fn new(store: S) -> Self {
        Runtime {
            store,
            machines: BTreeMap::new(),
            clock: Box::new(SystemClock),
            observer: None,
            max_attempts: 5,
            backoff: Duration::from_secs(1),
        }
    }

    /// Register a chart. Stored sessions refer to it by this name.
    pub fn chart(mut self, name: impl Into<String>, machine: impl Into<Arc<Machine>>) -> Self {
        self.machines.insert(name.into(), machine.into());
        self
    }

    /// Use another clock. All workers on one database need the same time.
    pub fn clock(mut self, clock: impl Clock + 'static) -> Self {
        self.clock = Box::new(clock);
        self
    }

    /// Observe every effect, for logs and for the invocations that the host runs. This happens
    /// just before the delivery is saved. If saving fails, the delivery and its effects are
    /// repeated, so starting the same work twice must be harmless.
    pub fn on_effect(mut self, f: impl FnMut(&Effect) + 'static) -> Self {
        self.observer = Some(Box::new(f));
        self
    }

    /// How often to try an event before giving it up. The default is 5.
    pub fn max_attempts(mut self, n: u32) -> Self {
        self.max_attempts = n.max(1);
        self
    }

    /// How long to wait after the first failure. It doubles each time, up to an hour. The
    /// default is a second.
    pub fn backoff(mut self, first: Duration) -> Self {
        self.backoff = first;
        self
    }

    /// The store.
    pub fn store(&mut self) -> &mut S {
        &mut self.store
    }

    /// Start a session and return its id.
    pub fn start(&mut self, chart: &str, options: StartOptions) -> Result<String> {
        let machine =
            self.machines.get(chart).ok_or_else(|| StoreError::UnknownChart(chart.into()))?;
        let step = machine.start(options).map_err(StoreError::Engine)?;
        let id = step.memory.session_id().to_string();
        let memory = serde_json::to_string(&step.memory).map_err(StoreError::Memory)?;
        let session = StoredSession { id: id.clone(), chart: chart.into(), memory };
        if !self.store.create(&session, &changes(&step, self.clock.now_ms()))? {
            return Err(StoreError::SessionExists(id));
        }
        if let Some(observe) = &mut self.observer {
            step.effects.iter().for_each(observe);
        }
        Ok(id)
    }

    /// Send an event to a session. A later [`Runtime::tick`] delivers it, here or in any other
    /// process on the same database.
    pub fn send(&mut self, session: &str, event: impl Into<Event>) -> Result<()> {
        self.send_after(session, event, Duration::ZERO)
    }

    /// Send an event that becomes due later.
    pub fn send_after(
        &mut self,
        session: &str,
        event: impl Into<Event>,
        delay: Duration,
    ) -> Result<()> {
        let delay_ms = millis(delay);
        let due = self.clock.now_ms().saturating_add(delay_ms);
        // Not marked as delayed: that is for what a session sent itself, and ends with it.
        let request = SendRequest {
            event: event.into(),
            source: String::new(),
            target: session.into(),
            delay_ms: 0,
        };
        if self.store.push(session, due, &request)? {
            Ok(())
        } else {
            Err(StoreError::UnknownSession(session.into()))
        }
    }

    /// Deliver every event that is due, also those that the deliveries send. Returns how many
    /// succeeded.
    pub fn tick(&mut self) -> Result<usize> {
        let mut count = 0;
        while let Some(delivered) = self.deliver_next()? {
            count += usize::from(delivered);
        }
        Ok(count)
    }

    /// Deliver one event. Returns whether it succeeded, or `None` if nothing is due.
    pub fn deliver_next(&mut self) -> Result<Option<bool>> {
        let now = self.clock.now_ms();
        let Runtime { store, machines, observer, max_attempts, backoff, clock } = self;
        let mut delivered = false;
        let found = store.deliver(now, &mut |d| {
            let error = match advance(machines, d, now) {
                Ok((outcome, effects)) => {
                    if let Some(observe) = observer {
                        effects.iter().for_each(observe);
                    }
                    delivered = true;
                    return outcome;
                }
                Err(e) => e,
            };
            let attempt = d.attempts.saturating_add(1);
            if attempt >= *max_attempts {
                return Outcome::Dead(error);
            }
            let wait = backoff.saturating_mul(1 << (attempt - 1).min(30)).min(MAX_BACKOFF);
            // From now, not from when the delivery began: a slow failure still gets its pause.
            Outcome::Retry(clock.now_ms().max(now).saturating_add(millis(wait).max(1)))
        })?;
        Ok(found.then_some(delivered))
    }

    /// When the next event can be delivered, on this runtime's clock. Sleep until then, but
    /// not for long: another process may send something.
    pub fn next_due(&mut self) -> Result<Option<u64>> {
        self.store.next_due()
    }

    /// The memory of a session.
    pub fn memory(&mut self, session: &str) -> Result<Option<WorkingMemory>> {
        let stored = self.store.load(session)?;
        stored.map(|s| serde_json::from_str(&s.memory)).transpose().map_err(StoreError::Memory)
    }

    /// The events that were given up, oldest first.
    pub fn dead_letters(&mut self) -> Result<Vec<DeadLetter>> {
        self.store.dead_letters()
    }
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

fn changes(step: &Step, now: u64) -> Vec<Change> {
    let change = |e: &Effect| match e {
        Effect::Send(r) => Some(Change::Push(now.saturating_add(r.delay_ms), r.clone())),
        Effect::Cancel { session, send_id } => {
            Some(Change::Cancel { session: session.clone(), send_id: send_id.clone() })
        }
        Effect::EndSession { session } => Some(Change::EndSession(session.clone())),
        _ => None, // for the observer
    };
    step.effects.iter().filter_map(change).collect()
}

/// Run the chart. The error is a text, since it ends up in the dead letters.
fn advance(
    machines: &BTreeMap<String, Arc<Machine>>,
    d: &Delivery,
    now: u64,
) -> std::result::Result<(Outcome, Vec<Effect>), String> {
    let chart = &d.session.chart;
    let machine =
        machines.get(chart).ok_or_else(|| StoreError::UnknownChart(chart.clone()).to_string())?;
    let memory: WorkingMemory =
        serde_json::from_str(&d.session.memory).map_err(|e| StoreError::Memory(e).to_string())?;
    let request: SendRequest =
        serde_json::from_str(&d.request).map_err(|e| format!("the event is unreadable: {e}"))?;
    if !memory.is_running() {
        return Ok((Outcome::Done { memory: None, changes: Vec::new() }, Vec::new()));
    }
    let step =
        machine.deliver(&memory, &request.target, request.event).map_err(|e| e.to_string())?;
    let changes = changes(&step, now);
    // Databases end a text there. JSON escapes it, but ids are stored as they are.
    let has_nul = |s: &str| s.contains('\0');
    if changes.iter().any(|c| match c {
        Change::Push(_, r) => r.event.send_id.as_deref().is_some_and(has_nul),
        Change::Cancel { send_id, .. } => has_nul(send_id),
        Change::EndSession(_) => false,
    }) {
        return Err("a send id contains a NUL character".into());
    }
    let memory = serde_json::to_string(&step.memory).map_err(|e| e.to_string())?;
    Ok((Outcome::Done { memory: Some(memory), changes }, step.effects))
}

/// Databases have no unsigned numbers.
#[cfg(any(feature = "sqlite", feature = "postgres"))]
fn to_db(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

#[cfg(any(feature = "sqlite", feature = "postgres"))]
fn from_db(n: i64) -> u64 {
    u64::try_from(n).unwrap_or(0)
}

#[cfg(any(feature = "sqlite", feature = "postgres"))]
fn request_json(r: &SendRequest) -> Result<String> {
    serde_json::to_string(r).map_err(StoreError::Memory)
}
