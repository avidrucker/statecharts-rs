//! Event queues, clocks, and a [`Session`] that ties a machine to both.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::data::Data;
use crate::event::Event;
use crate::machine::{Effect, EngineError, Machine, SendRequest, StartOptions, Step};
use crate::memory::WorkingMemory;

/// Events delivered by one `send` or `tick` before giving up on a busy loop.
const MAX_DELIVERIES: usize = 100_000;

/// The delivery seam: holds events until they are due. Times are milliseconds on
/// the session's [`Clock`].
pub trait EventQueue {
    /// Accept an event that is due at `due_ms`.
    fn push(&mut self, due_ms: u64, request: SendRequest);

    /// Remove and return the earliest event due at or before `now_ms`. Events due
    /// at the same time come out in the order they went in.
    fn pop_due(&mut self, now_ms: u64) -> Option<SendRequest>;

    /// When the next event is due.
    fn next_due(&self) -> Option<u64>;

    /// Drop the undelivered events that `session` sent with this id.
    fn cancel(&mut self, session: &str, send_id: &str);

    /// Drop everything addressed to `session`, and its own delayed events.
    fn end_session(&mut self, session: &str);
}

/// The default in-memory queue. It is serializable, so timers can be stored next
/// to working memory.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MemoryQueue {
    /// Sorted by due time, ties in insertion order.
    pending: Vec<(u64, SendRequest)>,
}

impl MemoryQueue {
    /// The number of waiting events.
    pub fn len(&self) -> usize {
        self.pending.len()
    }

    /// True if nothing is waiting.
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}

impl EventQueue for MemoryQueue {
    fn push(&mut self, due_ms: u64, request: SendRequest) {
        let at = self.pending.partition_point(|(due, _)| *due <= due_ms);
        self.pending.insert(at, (due_ms, request));
    }

    fn pop_due(&mut self, now_ms: u64) -> Option<SendRequest> {
        (self.next_due()? <= now_ms).then(|| self.pending.remove(0).1)
    }

    fn next_due(&self) -> Option<u64> {
        self.pending.first().map(|(due, _)| *due)
    }

    fn cancel(&mut self, session: &str, send_id: &str) {
        self.pending
            .retain(|(_, r)| !(r.source == session && r.event.send_id.as_deref() == Some(send_id)));
    }

    fn end_session(&mut self, session: &str) {
        self.pending
            .retain(|(_, r)| r.target != session && !(r.source == session && r.delay_ms > 0));
    }
}

/// A source of time.
pub trait Clock {
    /// The current time in milliseconds.
    fn now_ms(&self) -> u64;

    /// Block until `due_ms`.
    fn wait_until(&self, due_ms: u64);
}

/// Wall-clock time since the Unix epoch, so stored timers stay meaningful after a
/// restart.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    }

    fn wait_until(&self, due_ms: u64) {
        std::thread::sleep(Duration::from_millis(due_ms.saturating_sub(self.now_ms())));
    }
}

/// A clock that moves only when told to. Clones share the same time.
#[derive(Clone, Debug, Default)]
pub struct ManualClock(Arc<AtomicU64>);

impl ManualClock {
    /// A clock at time zero.
    pub fn new() -> Self {
        Self::default()
    }

    /// Move time forward.
    pub fn advance(&self, by: Duration) {
        self.0.fetch_add(u64::try_from(by.as_millis()).unwrap_or(u64::MAX), Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }

    /// Jumps straight to `due_ms`.
    fn wait_until(&self, due_ms: u64) {
        self.0.fetch_max(due_ms, Ordering::SeqCst);
    }
}

/// A stored session: working memory plus its pending timers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snapshot<Q = MemoryQueue> {
    /// The session.
    pub memory: WorkingMemory,
    /// Its undelivered events.
    pub queue: Q,
}

type Observer = Box<dyn FnMut(&Effect)>;

/// Configures a [`Session`].
pub struct SessionBuilder<Q: EventQueue = MemoryQueue> {
    machine: Arc<Machine>,
    queue: Q,
    clock: Box<dyn Clock>,
    options: StartOptions,
    observer: Option<Observer>,
}

impl<Q: EventQueue> SessionBuilder<Q> {
    /// Use another clock.
    pub fn clock(mut self, clock: impl Clock + 'static) -> Self {
        self.clock = Box::new(clock);
        self
    }

    /// Use another queue.
    pub fn queue<R: EventQueue>(self, queue: R) -> SessionBuilder<R> {
        SessionBuilder {
            machine: self.machine,
            queue,
            clock: self.clock,
            options: self.options,
            observer: self.observer,
        }
    }

    /// Choose the session id.
    pub fn session_id(mut self, id: impl Into<String>) -> Self {
        self.options.session_id = Some(id.into());
        self
    }

    /// Override an initial data model value.
    pub fn data(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        self.options.data.insert(key.into(), value.into());
        self
    }

    /// Observe every effect as it is carried out. This is how a host sees logs
    /// and the invocations it must run.
    pub fn on_effect(mut self, f: impl FnMut(&Effect) + 'static) -> Self {
        self.observer = Some(Box::new(f));
        self
    }

    /// Start a new session.
    pub fn start(self) -> Result<Session<Q>, EngineError> {
        let step = self.machine.start(self.options)?;
        let mut session = Session {
            machine: self.machine,
            memory: step.memory.clone(),
            queue: self.queue,
            clock: self.clock,
            observer: self.observer,
        };
        session.apply(step);
        session.tick()?;
        Ok(session)
    }

    /// Continue a stored session. Overdue timers fire on the next
    /// [`Session::tick`] or [`Session::send`].
    pub fn restore<R: EventQueue>(self, snapshot: Snapshot<R>) -> Session<R> {
        Session {
            machine: self.machine,
            memory: snapshot.memory,
            queue: snapshot.queue,
            clock: self.clock,
            observer: self.observer,
        }
    }
}

/// A running chart with its queue and clock.
pub struct Session<Q: EventQueue = MemoryQueue> {
    machine: Arc<Machine>,
    memory: WorkingMemory,
    queue: Q,
    clock: Box<dyn Clock>,
    observer: Option<Observer>,
}

impl<Q: EventQueue> fmt::Debug for Session<Q> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session").field("memory", &self.memory).finish_non_exhaustive()
    }
}

impl Session {
    /// Start a session with the default queue and the system clock. Accepts a
    /// `Chart` or an `Arc<Machine>`.
    pub fn start(machine: impl Into<Arc<Machine>>) -> Result<Self, EngineError> {
        Session::builder(machine).start()
    }

    /// Configure a session before starting it.
    pub fn builder(machine: impl Into<Arc<Machine>>) -> SessionBuilder {
        SessionBuilder {
            machine: machine.into(),
            queue: MemoryQueue::default(),
            clock: Box::new(SystemClock),
            options: StartOptions::default(),
            observer: None,
        }
    }
}

impl<Q: EventQueue> Session<Q> {
    /// Process an event, after anything that is already due, and then everything
    /// the chart sends without delay. On error the failing event has no effect.
    pub fn send(&mut self, event: impl Into<Event>) -> Result<&mut Self, EngineError> {
        self.tick()?;
        let step = self.machine.step(&self.memory, event)?;
        self.apply(step);
        self.tick()?;
        Ok(self)
    }

    /// Deliver every event that is due. Returns how many there were.
    pub fn tick(&mut self) -> Result<usize, EngineError> {
        let mut delivered = 0;
        while delivered < MAX_DELIVERIES {
            let Some(r) = self.queue.pop_due(self.clock.now_ms()) else {
                return Ok(delivered);
            };
            delivered += 1;
            let step = self.machine.deliver(&self.memory, &r.target, r.event)?;
            self.apply(step);
        }
        Err(EngineError::DidNotSettle { limit: MAX_DELIVERIES })
    }

    /// Wait for timers and deliver events until the session ends or nothing is
    /// pending. With a [`ManualClock`] this skips the waiting. A chart that keeps
    /// rescheduling itself never returns from here; use [`Session::next_due`] to
    /// drive it from your own loop.
    pub fn run_until_idle(&mut self) -> Result<(), EngineError> {
        loop {
            self.tick()?;
            match self.queue.next_due() {
                Some(due) if self.memory.running => self.clock.wait_until(due),
                _ => return Ok(()),
            }
        }
    }

    /// When the next event is due, on this session's clock. Sleep until then in
    /// your event loop and call [`Session::tick`].
    pub fn next_due(&self) -> Option<u64> {
        self.queue.next_due()
    }

    fn apply(&mut self, step: Step) {
        self.memory = step.memory;
        let now = self.clock.now_ms();
        for effect in step.effects {
            if let Some(observe) = &mut self.observer {
                observe(&effect);
            }
            match effect {
                Effect::Send(r) => self.queue.push(now.saturating_add(r.delay_ms), r),
                Effect::Cancel { session, send_id } => self.queue.cancel(&session, &send_id),
                Effect::EndSession { session } => self.queue.end_session(&session),
                // The rest is for the observer.
                _ => {}
            }
        }
    }

    /// The machine.
    pub fn machine(&self) -> &Machine {
        &self.machine
    }

    /// The working memory.
    pub fn memory(&self) -> &WorkingMemory {
        &self.memory
    }

    /// Active state ids, ancestors included.
    pub fn configuration(&self) -> &BTreeSet<String> {
        self.memory.configuration()
    }

    /// Is the state active?
    pub fn in_state(&self, id: &str) -> bool {
        self.memory.in_state(id)
    }

    /// The data model.
    pub fn data(&self) -> &Data {
        self.memory.data()
    }

    /// False once a top-level final state has been entered.
    pub fn is_running(&self) -> bool {
        self.memory.is_running()
    }

    /// Copy the session's memory and pending events, for storage.
    pub fn snapshot(&self) -> Snapshot<Q>
    where
        Q: Clone,
    {
        Snapshot { memory: self.memory.clone(), queue: self.queue.clone() }
    }
}
