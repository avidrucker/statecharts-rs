//! Sessions in a database. Every test runs on each store that is compiled in.
//!
//! Postgres is found through `DATABASE_URL`. Without a server its tests do nothing, unless
//! `REQUIRE_POSTGRES` is set, as in CI.
#![cfg(any(feature = "sqlite", feature = "postgres"))]

use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::Duration;

use statecharts::store::*;
use statecharts::*;

/// Opens the same database again and again, as other processes would.
trait Db: Sync {
    type Store: Store;
    fn open(&self) -> Self::Store;
}

const SECOND: Duration = Duration::from_secs(1);

static NUMBER: AtomicU64 = AtomicU64::new(0);

#[cfg(any(feature = "sqlite", feature = "postgres"))]
fn unique() -> String {
    format!("{}_{}", std::process::id(), NUMBER.fetch_add(1, Ordering::Relaxed))
}

#[cfg(feature = "sqlite")]
struct File(std::path::PathBuf);

#[cfg(feature = "sqlite")]
impl File {
    fn new() -> Option<Self> {
        let dir = std::env::temp_dir().join(format!("statecharts_store_{}", unique()));
        std::fs::create_dir_all(&dir).unwrap();
        Some(File(dir))
    }
}

#[cfg(feature = "sqlite")]
impl Db for File {
    type Store = SqliteStore;
    fn open(&self) -> SqliteStore {
        SqliteStore::open(self.0.join("db")).unwrap()
    }
}

#[cfg(feature = "sqlite")]
impl Drop for File {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(feature = "postgres")]
struct Schema(String, String);

#[cfg(feature = "postgres")]
fn connect(url: &str) -> std::result::Result<::postgres::Client, ::postgres::Error> {
    ::postgres::Client::connect(url, ::postgres::NoTls)
}

#[cfg(feature = "postgres")]
impl Schema {
    fn new() -> Option<Self> {
        let url = std::env::var("DATABASE_URL")
            .unwrap_or("postgres://postgres:postgres@localhost:5432/statecharts_dev".into());
        let mut admin = match connect(&url) {
            Ok(c) => c,
            Err(e) if std::env::var_os("REQUIRE_POSTGRES").is_some() => panic!("{e}"),
            Err(_) => return None,
        };
        let name = format!("rs_{}", unique());
        admin.batch_execute(&format!("CREATE SCHEMA {name}")).unwrap();
        Some(Schema(url, name))
    }
}

#[cfg(feature = "postgres")]
impl Db for Schema {
    type Store = PostgresStore;
    fn open(&self) -> PostgresStore {
        let mut c = connect(&self.0).unwrap();
        // A test that waits for another worker's lock should fail, not hang.
        c.batch_execute(&format!("SET search_path TO {}; SET lock_timeout = '5s'", self.1))
            .unwrap();
        PostgresStore::new(c).unwrap()
    }
}

#[cfg(feature = "postgres")]
impl Drop for Schema {
    fn drop(&mut self) {
        let _ = connect(&self.0)
            .and_then(|mut c| c.batch_execute(&format!("DROP SCHEMA {} CASCADE", self.1)));
    }
}

/// `on_each!(name)` makes a test of `fn name(db: &impl Db)` for each store.
macro_rules! on_each {
    ($($name:ident)*) => {
        #[cfg(feature = "sqlite")]
        mod sqlite {
            $(#[test] fn $name() { super::$name(&super::File::new().unwrap()) })*
        }
        #[cfg(feature = "postgres")]
        mod postgres {
            $(#[test] fn $name() { if let Some(db) = super::Schema::new() { super::$name(&db) } })*
        }
    };
}

on_each! {
    a_crash_loses_nothing_and_repeats_nothing
    a_session_needs_a_new_id_and_an_event_a_session
    failures_are_spaced_out_and_counted
    a_quick_failure_waits_the_retry_delay
    the_retry_delay_counts_from_the_failure
    many_workers_keep_every_sessions_order
    one_session_does_not_hold_up_another
    removing_a_session_removes_its_events
    a_finished_child_s_delayed_send_is_discarded
    unreadable_rows_are_failures_of_their_event
    workers_may_create_the_tables_at_once
    effects_reach_the_host
    a_finished_session_leaves_no_events
    odd_characters_are_stored_or_refused
}
#[cfg(feature = "scxml")]
mod scxml_charts {
    use super::*;
    on_each! { every_scenario every_w3c_chart_gives_the_same_result_when_stored }
}

fn options(id: &str) -> StartOptions {
    StartOptions { session_id: Some(id.into()), ..Default::default() }
}

fn runtime<D: Db>(db: &D, clock: &ManualClock, m: &Arc<Machine>) -> Runtime<D::Store> {
    Runtime::new(db.open()).clock(clock.clone()).chart("c", m.clone())
}

/// Collects the number of each `e` event in `seen`. The event `loop` never settles.
fn collector(slow: impl Fn() + Send + Sync + 'static) -> Arc<Machine> {
    let chart = statechart()
        .data("seen", json!([]))
        .child(
            state("a")
                .handle("e", move |c| {
                    slow();
                    let mut seen = c.get("seen").cloned().unwrap();
                    seen.as_array_mut().unwrap().push(c.event_data("i").cloned().unwrap());
                    Op::assign("seen", seen)
                })
                .on("loop", "l"),
        )
        .child(state("l").transition(eventless().target("l")))
        .build()
        .unwrap();
    Arc::new(Machine::new(chart).max_steps(50))
}

fn numbered(i: usize) -> Event {
    Event::new("e").with_data(json!({ "i": i }))
}

fn seen<S: Store>(rt: &mut Runtime<S>, id: &str) -> Value {
    rt.memory(id).unwrap().unwrap().data()["seen"].clone()
}

/// Rule: src/store.rs, module docs: with several workers on one database, a session's events MUST be delivered one
///   at a time, in order.
/// Given: each store; 4 sessions with events 0 to 19 each, interleaved; each delivery takes
///   1 ms.
/// When: 6 workers, each with its own connection, tick until nothing is due.
/// Then: 80 events were delivered; every session saw [0..19] in order; no dead letters.
/// Kind: project
/// Catches: two deliveries of one session at once, which loses or reorders an update.
fn many_workers_keep_every_sessions_order<D: Db>(db: &D) {
    const SESSIONS: usize = 4;
    const EVENTS: usize = 20;
    let clock = ManualClock::new();
    let m = collector(|| std::thread::sleep(Duration::from_millis(1)));
    let mut rt = runtime(db, &clock, &m);
    for s in 0..SESSIONS {
        rt.start("c", options(&format!("s{s}"))).unwrap();
    }
    for i in 0..EVENTS {
        for s in 0..SESSIONS {
            rt.send(&format!("s{s}"), numbered(i)).unwrap();
        }
    }
    let delivered = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                let mut worker = runtime(db, &clock, &m);
                while worker.next_due().unwrap().is_some() {
                    delivered.fetch_add(worker.tick().unwrap(), Ordering::Relaxed);
                }
            });
        }
    });
    assert_eq!(delivered.into_inner(), SESSIONS * EVENTS);
    for s in 0..SESSIONS {
        assert_eq!(seen(&mut rt, &format!("s{s}")), json!((0..EVENTS).collect::<Vec<_>>()));
    }
    assert_eq!(rt.dead_letters().unwrap(), []);
}

/// Rule: src/store.rs, module docs: one delivery MUST be one transaction, so a worker that dies during an action MUST
///   leave the data and the queue as they were, and the event MUST be delivered at once by the
///   next worker, as its first attempt.
/// Given: each store; e adds 1 to n, sends echo (which adds 1 to echoes), then panics while the
///   crash flag is set; e is queued for s.
/// When: a worker ticks and panics; the flag is cleared; another tick runs, and one more.
/// Then: after the panic the data is {n: 0, echoes: 0}; the next tick delivers 2 and the data
///   is {n: 1, echoes: 1}; the last tick delivers 0 and nothing is due.
/// Kind: project
/// Catches: a partial commit (n changed, echo lost) or a lease that makes the next worker wait.
fn a_crash_loses_nothing_and_repeats_nothing<D: Db>(db: &D) {
    let crash = Arc::new(Mutex::new(true));
    let dies = crash.clone();
    let chart = statechart()
        .data("n", 0)
        .data("echoes", 0)
        .child(
            state("a")
                .transition(on("e").run(vec![
                    script(|c| Op::assign("n", c.get_i64("n").unwrap() + 1)),
                    send("echo").into(),
                    script(move |_| assert!(!*dies.lock().unwrap_or_else(|e| e.into_inner()))),
                ]))
                .handle("echo", |c| Op::assign("echoes", c.get_i64("echoes").unwrap() + 1)),
        )
        .build()
        .unwrap();
    let (clock, m) = (ManualClock::new(), Arc::new(Machine::new(chart)));
    let mut rt = runtime(db, &clock, &m);
    rt.start("c", options("s")).unwrap();
    rt.send("s", "e").unwrap();
    let state = |rt: &mut Runtime<D::Store>| json!(rt.memory("s").unwrap().unwrap().data());

    let mut worker = runtime(db, &clock, &m);
    assert!(catch_unwind(AssertUnwindSafe(|| worker.tick())).is_err());
    assert_eq!(state(&mut rt), json!({"n": 0, "echoes": 0}));
    *crash.lock().unwrap_or_else(|e| e.into_inner()) = false;
    // At once, and as the first attempt: nobody had to wait for the dead worker.
    assert_eq!(rt.tick().unwrap(), 2);
    assert_eq!(state(&mut rt), json!({"n": 1, "echoes": 1}));
    assert_eq!((rt.tick().unwrap(), rt.next_due().unwrap()), (0, None));
}

/// Rule: src/store.rs, module docs: other sessions MUST NOT wait for a session whose event fails.
/// Given: each store; bad has loop (never settles) then event 1 queued; good has event 2.
/// When: one tick runs.
/// Then: it delivers 1; bad saw [] and good saw [2].
/// Kind: project
/// Catches: a queue that stops at the first failure.
fn one_session_does_not_hold_up_another<D: Db>(db: &D) {
    // Only Postgres can deliver two at once, so this holds one up by a failure instead.
    let (clock, m) = (ManualClock::new(), collector(|| {}));
    let mut rt = runtime(db, &clock, &m);
    for s in ["bad", "good"] {
        rt.start("c", options(s)).unwrap();
    }
    rt.send("bad", "loop").unwrap();
    rt.send("bad", numbered(1)).unwrap();
    rt.send("good", numbered(2)).unwrap();
    assert_eq!(rt.tick().unwrap(), 1);
    assert_eq!((seen(&mut rt, "bad"), seen(&mut rt, "good")), (json!([]), json!([2])));
}

/// Rule: src/store.rs, module docs: on Postgres, while one worker is inside an action of a session, other workers
///   MUST deliver other sessions' events, and sending to the busy session MUST NOT wait.
/// Given: Postgres (skipped without it; a failure with REQUIRE_POSTGRES); session one with slow
///   (which blocks in its action) then fast queued; session two with fast queued.
/// When: a worker starts slow and blocks; meanwhile the test ticks and sends later to one.
/// Then: the tick delivers 1 (two's fast), the send succeeds, one is not in b and two is; after
///   the blocked action ends, one is in b.
/// Kind: project
/// Catches: a claim that locks the table, or waits on the busy session's row.
#[cfg(feature = "postgres")]
#[test]
fn postgres_workers_pass_over_a_busy_session() {
    let Some(db) = Schema::new() else { return };
    let (started, finish) = (Arc::new(Barrier::new(2)), Arc::new(Barrier::new(2)));
    let (s, f) = (started.clone(), finish.clone());
    let chart = statechart()
        .child(
            state("a")
                .transition(on("slow").target("b").run(script(move |_| {
                    s.wait();
                    f.wait();
                })))
                .on("fast", "b"),
        )
        .child(state("b"))
        .build()
        .unwrap();
    let (clock, m) = (ManualClock::new(), Arc::new(Machine::new(chart)));
    let mut rt = runtime(&db, &clock, &m);
    for (id, event) in [("one", "slow"), ("one", "fast"), ("two", "fast")] {
        if rt.memory(id).unwrap().is_none() {
            rt.start("c", options(id)).unwrap();
        }
        rt.send(id, event).unwrap();
    }
    let in_b = |rt: &mut Runtime<PostgresStore>, id| rt.memory(id).unwrap().unwrap().in_state("b");
    std::thread::scope(|scope| {
        scope.spawn(|| runtime(&db, &clock, &m).deliver_next().unwrap());
        started.wait();
        // The other worker is inside an action of session one.
        let delivered = rt.tick();
        let sent = rt.send("one", "later");
        let states = (in_b(&mut rt, "one"), in_b(&mut rt, "two"));
        finish.wait();
        assert_eq!(delivered.unwrap(), 1);
        sent.expect("sending must not wait either");
        assert_eq!(states, (false, true));
    });
    assert!(in_b(&mut rt, "one"));
}

/// Rule: src/store.rs, module docs: when a session ends, its pending events MUST be removed.
/// Given: each store; s in a, which sent t with a delay of 1 s; later is queued for 1 s; end is
///   queued now and leads to final z.
/// When: one tick runs.
/// Then: it delivers 1, and nothing is due.
/// Kind: project
/// Catches: timers of an ended session left in the queue, delivered to a session that is gone.
fn a_finished_session_leaves_no_events<D: Db>(db: &D) {
    let chart = statechart()
        .child(state("a").on_entry(send("t").delay(1000)).on("end", "z"))
        .child(final_state("z"))
        .build()
        .unwrap();
    let mut rt = runtime(db, &ManualClock::new(), &Arc::new(Machine::new(chart)));
    rt.start("c", options("s")).unwrap();
    rt.send_after("s", "later", SECOND).unwrap();
    rt.send("s", "end").unwrap();
    assert_eq!((rt.tick().unwrap(), rt.next_due().unwrap()), (1, None));
}

/// Rule: src/store.rs, module docs: data and send ids with NUL, quotes, backslashes, accents, emoji and a BOM MUST be
///   stored as they are; an id with NUL, which Postgres cannot store as text, MUST be refused as
///   a failed delivery.
/// Given: each store; max_attempts 1; data text with those characters; good sends t with id
///   "' 😀" and that text as data after 1 s; cancel cancels that id; bad sends with id "a\0b".
/// When: good, cancel and bad are sent, with a tick after each.
/// Then: the text reads back the same; good delivers 1 and the timer is due at 1000 ms; cancel
///   delivers 1 and nothing is due; bad delivers 0, and its dead letter mentions "NUL".
/// Kind: project
/// Catches: unescaped characters that corrupt or lose data, or a NUL id that breaks the queue.
fn odd_characters_are_stored_or_refused<D: Db>(db: &D) {
    let text = "\0 ' \" \\ é \u{1F600} \u{feff}";
    let chart = statechart()
        .data("text", text)
        .child(
            state("a")
                .transition(on("good").run(send("t").id("' \u{1F600}").data(text).delay(1000)))
                .transition(on("cancel").run(cancel("' \u{1F600}")))
                .transition(on("bad").run(send("t").id("a\0b").delay(1000))),
        )
        .build()
        .unwrap();
    let mut rt = runtime(db, &ManualClock::new(), &Arc::new(Machine::new(chart))).max_attempts(1);
    rt.start("c", options("s")).unwrap();
    assert_eq!(rt.memory("s").unwrap().unwrap().data()["text"], text);
    rt.send("s", "good").unwrap();
    assert_eq!((rt.tick().unwrap(), rt.next_due().unwrap()), (1, Some(1000)));
    rt.send("s", "cancel").unwrap();
    assert_eq!((rt.tick().unwrap(), rt.next_due().unwrap()), (1, None));
    rt.send("s", "bad").unwrap();
    assert_eq!(rt.tick().unwrap(), 0);
    assert!(rt.dead_letters().unwrap()[0].error.contains("NUL"));
}

/// Rule: src/store.rs, module docs: a failed delivery MUST be tried again after a growing delay (100, 200, 400 ms here)
///   while the session's later events wait; after max_attempts it MUST move to dead letters,
///   and the session MUST go on at once.
/// Given: each store; max_attempts 4, backoff 100 ms; s has loop (never settles) then event 7.
/// When: deliver_next runs at each due time 100, 300 and 700 ms, and once 1 ms before each.
/// Then: each attempt fails and the next event waits; nothing is delivered before a due time;
///   after the 4th failure the dead letter for s has 4 attempts, time 700, event loop and an
///   error mentioning 50 (the step limit); then event 7 is delivered, and s saw [7].
/// Kind: project
/// Catches: retries at once, a delay that does not grow, the wrong cap, or a later event that
///   overtakes.
fn failures_are_spaced_out_and_counted<D: Db>(db: &D) {
    let (clock, m) = (ManualClock::new(), collector(|| {}));
    let mut rt = runtime(db, &clock, &m).max_attempts(4).backoff(Duration::from_millis(100));
    rt.start("c", options("s")).unwrap();
    rt.send("s", "loop").unwrap();
    rt.send("s", numbered(7)).unwrap();
    for due in [100, 300, 700] {
        assert_eq!(rt.deliver_next().unwrap(), Some(false));
        assert_eq!(rt.deliver_next().unwrap(), None, "the next event has to wait");
        assert_eq!(rt.next_due().unwrap(), Some(due));
        clock.wait_until(due - 1);
        assert_eq!(rt.deliver_next().unwrap(), None);
        clock.wait_until(due);
    }
    assert_eq!(rt.dead_letters().unwrap(), []);
    assert_eq!(rt.deliver_next().unwrap(), Some(false));
    assert_eq!(rt.deliver_next().unwrap(), Some(true), "the session goes on at once");
    let letters = rt.dead_letters().unwrap();
    let [d] = letters.as_slice() else { panic!("{letters:?}") };
    assert_eq!((d.session.as_str(), d.attempts, d.at), ("s", 4, 700));
    let request: SendRequest = serde_json::from_str(&d.request).unwrap();
    assert_eq!(request.event.name, "loop");
    assert!(d.error.contains("50"), "{}", d.error);
    assert_eq!(seen(&mut rt, "s"), json!([7]));
}

/// When a failed delivery may be tried again: (the time it failed, its next due time).
/// Handling `slow` takes 5 seconds; both events then fail.
fn retry_after<D: Db>(db: &D, event: &str) -> (u64, Option<u64>) {
    let clock = ManualClock::new();
    let slow = clock.clone();
    let chart = statechart()
        .child(state("a").on("fast", "l").transition(on("slow").target("l").when(move |_| {
            slow.advance(Duration::from_secs(5));
            true
        })))
        .child(state("l").transition(eventless().target("l")))
        .build()
        .unwrap();
    let m = Arc::new(Machine::new(chart).max_steps(50));
    let mut rt = runtime(db, &clock, &m).max_attempts(4).backoff(Duration::from_millis(100));
    rt.start("c", options("s")).unwrap();
    rt.send("s", event).unwrap();
    assert_eq!(rt.deliver_next().unwrap(), Some(false));
    assert_eq!(rt.deliver_next().unwrap(), None, "too soon to try again");
    (clock.now_ms(), rt.next_due().unwrap())
}

/// Rule: src/store.rs, module docs: a failed delivery MUST be tried again only after the retry delay.
/// Given: each store; backoff 100 ms; fast fails at once, at time 0.
/// When: deliver_next runs, and again at once.
/// Then: the second gets nothing; the failure was at 0 and the next due time is 100.
/// Kind: project
/// Catches: a fix for slow failures that changes quick ones (control arm).
fn a_quick_failure_waits_the_retry_delay<D: Db>(db: &D) {
    assert_eq!(retry_after(db, "fast"), (0, Some(100)));
}

/// Rule: src/store.rs, module docs: the retry delay MUST count from the failure, not from the start of the delivery.
/// Given: each store; backoff 100 ms; slow advances the clock 5 s before it fails.
/// When: deliver_next runs, and again at once.
/// Then: the second gets nothing; the failure was at 5,000 and the next due time is 5,100.
/// Kind: project
/// Catches: a delay counted from the claim, so a slow failure is retried at once.
fn the_retry_delay_counts_from_the_failure<D: Db>(db: &D) {
    assert_eq!(retry_after(db, "slow"), (5_000, Some(5_100)));
}

/// Rule: README.md, Differences from statecharts-py: starting a session MUST name a known chart
///   and an unused id (or generate one); sending MUST name a known session.
/// Given: each store; chart c.
/// When: x is started; s is started and gets event 1; s is started again; t gets e; a session
///   starts without an id; event 2 is sent to s after 5 ms.
/// Then: UnknownChart for x; "s"; SessionExists for the second s, which still saw [1];
///   UnknownSession for t, and no t is stored; the generated session exists; a tick delivers 0
///   and the next due time is 5.
/// Kind: project
/// Catches: a second start that overwrites a session, or events queued for unknown sessions.
fn a_session_needs_a_new_id_and_an_event_a_session<D: Db>(db: &D) {
    let (clock, m) = (ManualClock::new(), collector(|| {}));
    let mut rt = runtime(db, &clock, &m);
    assert!(matches!(rt.start("x", options("s")), Err(StoreError::UnknownChart(_))));
    assert_eq!(rt.start("c", options("s")).unwrap(), "s");
    rt.send("s", numbered(1)).unwrap();
    rt.tick().unwrap();
    assert!(matches!(rt.start("c", options("s")), Err(StoreError::SessionExists(_))));
    assert_eq!(seen(&mut rt, "s"), json!([1]), "the first one is as it was");
    assert!(matches!(rt.send("t", "e"), Err(StoreError::UnknownSession(_))));
    assert!(rt.memory("t").unwrap().is_none());
    let generated = rt.start("c", StartOptions::default()).unwrap();
    assert!(rt.memory(&generated).unwrap().is_some());
    rt.send_after("s", numbered(2), Duration::from_millis(5)).unwrap();
    assert_eq!((rt.tick().unwrap(), rt.next_due().unwrap()), (0, Some(5)));
}

/// Rule: W3C SCXML 6.2 (send, delay): if the session ends before the delay elapses, the
///   processor MUST discard the message.
/// Given: each store; s invokes kid; kid sends late to #_parent with a delay of 1 s, then
///   finishes at once.
/// When: 1 s passes and a tick runs.
/// Then: s is still in p (late was not delivered), and nothing is due.
/// Kind: standard
/// Catches: a finished child's delayed send kept and delivered after the child ended.
fn a_finished_child_s_delayed_send_is_discarded<D: Db>(db: &D) {
    let kid = statechart()
        .child(
            state("c")
                .on_entry(send("late").target("#_parent").delay(1000))
                .transition(eventless().target("end")),
        )
        .child(final_state("end"))
        .build()
        .unwrap();
    let chart = statechart()
        .child(state("p").invoke(Invoke::chart(kid).id("kid")).on("late", "got"))
        .child(state("got"))
        .build()
        .unwrap();
    let clock = ManualClock::new();
    let mut rt = runtime(db, &clock, &Arc::new(Machine::new(chart)));
    rt.start("c", options("s")).unwrap();
    while rt.tick().unwrap() > 0 {}
    clock.advance(SECOND);
    while rt.tick().unwrap() > 0 {}
    let config = rt.memory("s").unwrap().unwrap().configuration().clone();
    assert!(config.contains("p") && !config.contains("got"), "{config:?}");
    assert_eq!(rt.next_due().unwrap(), None);
}

/// Rule: src/store.rs, module docs: removing a session MUST remove its queued events, so a new session with the same
///   id does not receive them.
/// Given: each store; s and t each with event 1 queued.
/// When: s is removed; a tick runs; s is started again and a tick runs.
/// Then: s is gone; the first tick delivers 1 (t's); the second delivers 0, and the new s saw [].
/// Kind: project
/// Catches: orphan events left in the queue and delivered to a later session.
fn removing_a_session_removes_its_events<D: Db>(db: &D) {
    let (clock, m) = (ManualClock::new(), collector(|| {}));
    let mut rt = runtime(db, &clock, &m);
    for s in ["s", "t"] {
        rt.start("c", options(s)).unwrap();
        rt.send(s, numbered(1)).unwrap();
    }
    rt.store().remove("s").unwrap();
    assert!(rt.memory("s").unwrap().is_none());
    assert_eq!(rt.tick().unwrap(), 1);
    rt.start("c", options("s")).unwrap();
    assert_eq!((rt.tick().unwrap(), seen(&mut rt, "s")), (0, json!([])));
}

/// Rule: src/store.rs, module docs: an event whose session memory cannot be read, or whose chart is not registered,
///   MUST be a failed delivery of that event, and MUST NOT stop other sessions.
/// Given: each store; max_attempts 1; session memory with memory "{", session chart with chart
///   "gone", each with e queued; good with event 1.
/// When: one tick runs.
/// Then: it delivers 1; the dead letters' errors contain "unreadable" and "\"gone\""; reading
///   memory gives StoreError::Memory.
/// Kind: project
/// Catches: a load error that escapes tick and blocks the queue.
fn unreadable_rows_are_failures_of_their_event<D: Db>(db: &D) {
    let (clock, m) = (ManualClock::new(), collector(|| {}));
    let mut rt = runtime(db, &clock, &m).max_attempts(1);
    rt.start("c", options("good")).unwrap();
    for (id, chart, memory) in [("memory", "c", "{"), ("chart", "gone", "{}")] {
        let s = StoredSession { id: id.into(), chart: chart.into(), memory: memory.into() };
        assert!(rt.store().create(&s, &[]).unwrap());
        rt.send(id, "e").unwrap();
    }
    rt.send("good", numbered(1)).unwrap();
    assert_eq!(rt.tick().unwrap(), 1);
    let errors: Vec<_> = rt.dead_letters().unwrap().into_iter().map(|d| d.error).collect();
    assert!(errors[0].contains("unreadable") && errors[1].contains("\"gone\""), "{errors:?}");
    assert!(matches!(rt.memory("memory"), Err(StoreError::Memory(_))));
}

/// Rule: src/store.rs, module docs: several workers MUST be able to open a new database at the same moment.
/// Given: each store, with no tables yet.
/// When: 8 threads, released together, each open the store.
/// Then: none panics.
/// Kind: project
/// Catches: CREATE TABLE races that fail for the losers.
fn workers_may_create_the_tables_at_once<D: Db>(db: &D) {
    let start = Barrier::new(8);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                start.wait();
                drop(db.open());
            });
        }
    });
}

/// Another process has just created the file and is busy with it for a moment.
#[cfg(feature = "sqlite")]
fn open_while_locked(lock: &str) {
    let file = File::new().unwrap();
    let other = rusqlite::Connection::open(file.0.join("db")).unwrap();
    other.execute_batch(&format!("CREATE TABLE other (x); BEGIN {lock}")).unwrap();
    std::thread::scope(|scope| {
        let opened = scope.spawn(|| SqliteStore::open(file.0.join("db")).map(drop));
        std::thread::sleep(Duration::from_millis(200));
        assert!(!opened.is_finished(), "it didn't wait: {:?}", opened.join());
        other.execute_batch("COMMIT").unwrap();
        opened.join().unwrap().unwrap();
    });
}

/// Rule: src/store/sqlite.rs: opening a SQLite store MUST wait while another connection holds a
///   lock on the file.
/// Given: another connection has created the file and holds BEGIN EXCLUSIVE.
/// When: SqliteStore::open runs in a thread; after 200 ms the other commits.
/// Then: it had not finished after 200 ms, and then opened.
/// Kind: project
/// Catches: a fix for write locks that breaks this case (control arm).
#[cfg(feature = "sqlite")]
#[test]
fn control_opening_waits_for_an_exclusive_lock() {
    open_while_locked("EXCLUSIVE");
}

/// Rule: src/store/sqlite.rs: opening MUST also wait while another connection holds a write
///   lock, when opening switches the file to write-ahead logging.
/// Given: another connection has created the file and holds BEGIN IMMEDIATE.
/// When: SqliteStore::open runs in a thread; after 200 ms the other commits.
/// Then: it had not finished after 200 ms, and then opened.
/// Kind: project
/// Catches: PRAGMA journal_mode=WAL failing at once with "database is locked".
#[cfg(feature = "sqlite")]
#[test]
fn prove_opening_waits_for_a_write_lock() {
    open_while_locked("IMMEDIATE");
}

/// Rule: src/store.rs, module docs: effects of a delivery (starting a host invocation, a <log>) MUST reach on_effect
///   only when the delivery succeeds.
/// Given: each store; max_attempts 1; go enters busy, which invokes host job j; done.invoke.j
///   enters done, which logs "label"; loop enters l, which logs "never" and never settles.
/// When: go, loop and done.invoke.j are queued, and one tick runs.
/// Then: the effects are ["start j", "label"].
/// Kind: project
/// Catches: effects of a failed delivery reported to the host.
fn effects_reach_the_host<D: Db>(db: &D) {
    let chart = statechart()
        .child(state("idle").on("go", "busy"))
        .child(
            state("busy")
                .invoke(Invoke::host("job", "x").id("j"))
                .on("done.invoke.j", "done")
                .on("loop", "l"),
        )
        .child(state("done").on_entry(log("label", 1)))
        .child(state("l").on_entry(log("never", 1)).transition(eventless().target("l")))
        .build()
        .unwrap();
    let m = Arc::new(Machine::new(chart).with_host_invocation("job").max_steps(50));
    let effects = Rc::new(RefCell::new(Vec::new()));
    let sink = effects.clone();
    let mut rt = runtime(db, &ManualClock::new(), &m).max_attempts(1).on_effect(move |e| {
        sink.borrow_mut().push(match e {
            Effect::StartInvocation { invoke_id, .. } => format!("start {invoke_id}"),
            Effect::Log { label, .. } => label.clone().unwrap(),
            e => format!("{e:?}"),
        });
    });
    rt.start("c", options("s")).unwrap();
    rt.send("s", "go").unwrap();
    rt.send("s", "loop").unwrap(); // fails, so its logs don't count
    rt.send("s", Event::done_invoke("j", Value::Null)).unwrap();
    rt.tick().unwrap();
    assert_eq!(*effects.borrow(), ["start j", "label"]);
}

// ---- The scenarios that all ports share ------------------------------------

/// Rule: statecharts-py docs/guide/durability.md; tests/fixtures/storage_scenarios.json records
///   what every durable store MUST do, for all ports.
/// Given: each store; each scenario (at least 8), with its own clock hour and id prefix.
/// When: its steps run, with a new runtime for each step.
/// Then: every expect, dead and next_due step finds what the file says.
/// Kind: project
/// Catches: a store that differs from the shared scenarios: lost, repeated or reordered events,
///   wrong retries or due times.
#[cfg(feature = "scxml")]
fn every_scenario<D: Db>(db: &D) {
    let file = std::fs::read_to_string("tests/fixtures/storage_scenarios.json").unwrap();
    let doc: Value = serde_json::from_str(&file).unwrap();
    let scenarios = doc["scenarios"].as_array().unwrap();
    assert!(scenarios.len() >= 8);
    let mut given_up = 0;
    for (number, scenario) in scenarios.iter().enumerate() {
        let chart = scxml::from_str(scenario["chart"].as_str().unwrap()).unwrap();
        let m = Arc::new(Machine::new(chart).max_steps(200));
        // One database for all, so ids need a prefix, and each scenario its own hour.
        let clock = ManualClock::new();
        let begin = 10_000_000 * number as u64;
        clock.wait_until(begin);
        let id = |v: &Value| format!("{number}:{}", v.as_str().unwrap());
        for step in scenario["steps"].as_array().unwrap() {
            let place = format!("{} {step}", scenario["name"]);
            let mut rt = runtime(db, &clock, &m);
            let (op, arg) = step.as_object().unwrap().iter().next().unwrap();
            match op.as_str() {
                "start" => drop(rt.start("c", options(&id(arg))).unwrap()),
                "send" | "queue" => rt.send(&id(&arg[0]), arg[1].as_str().unwrap()).unwrap(),
                "sleep" | "advance" => clock.advance(Duration::from_millis(arg.as_u64().unwrap())),
                "expect" => {
                    for (s, want) in arg.as_object().unwrap() {
                        let memory = rt.memory(&id(&json!(s))).unwrap().unwrap();
                        for (what, value) in want.as_object().unwrap() {
                            match what.as_str() {
                                "states" => {
                                    assert_eq!(json!(memory.configuration()), *value, "{place}")
                                }
                                "running" => assert_eq!(memory.is_running(), *value, "{place}"),
                                "data" => {
                                    for (k, v) in value.as_object().unwrap() {
                                        assert_eq!(memory.data()[k], *v, "{place}");
                                    }
                                }
                                other => panic!("{other}"),
                            }
                        }
                    }
                }
                "dead" => {
                    let letters = rt.dead_letters().unwrap();
                    let found: Vec<_> = letters[given_up..]
                        .iter()
                        .map(|d| {
                            let r: SendRequest = serde_json::from_str(&d.request).unwrap();
                            let session = d.session.split_once(':').unwrap().1;
                            json!([session, r.event.name, d.attempts])
                        })
                        .collect();
                    assert_eq!(json!(found), *arg, "{place}");
                }
                "next_due" => {
                    let due = rt.next_due().unwrap().map(|t| t - begin);
                    assert_eq!(json!(due), *arg, "{place}");
                }
                other => panic!("{other}"),
            }
            if matches!(op.as_str(), "start" | "send" | "advance") {
                rt.tick().unwrap();
            }
        }
        // The next scenario expects an empty queue.
        let mut rt = runtime(db, &clock, &m);
        given_up = rt.dead_letters().unwrap().len();
        for s in ["s", "good", "bad"] {
            rt.store().remove(&id(&json!(s))).unwrap();
        }
    }
}

/// Rule: src/store.rs, module docs: a chart run in a database, read back before every event, MUST end as it does in
///   memory.
/// Given: each store; the 159 W3C charts (not sub-charts).
/// When: each runs in memory, and in the store one delivery at a time, the clock jumping to the
///   next due time.
/// Then: configuration and running agree for every chart; 159 ran, and more than 20 stored a
///   running child at some point.
/// Kind: project
/// Catches: anything the stored form loses or changes: states, data, timers, children.
#[cfg(feature = "scxml")]
fn every_w3c_chart_gives_the_same_result_when_stored<D: Db>(db: &D) {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/w3c/cases");
    let (mut charts, mut with_children) = (0, 0);
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_str().unwrap().to_string();
        if path.extension().is_none_or(|e| e != "scxml") || name.contains("sub") {
            continue;
        }
        let chart = scxml::from_file(&path).unwrap();
        let m = Arc::new(Machine::new(chart).with_chart_loader(scxml::file_loader(&dir)));
        let clock = ManualClock::new();
        let mut expected = Session::builder(m.clone())
            .clock(ManualClock::new())
            .session_id(name.clone())
            .start()
            .unwrap();
        expected.run_until_idle().unwrap();

        let mut rt = runtime(db, &clock, &m);
        rt.start("c", options(&name)).unwrap();
        let mut stored_child = false;
        while rt.memory(&name).unwrap().unwrap().is_running() {
            stored_child |= rt.memory(&name).unwrap().unwrap().invocation_ids().next().is_some();
            let Some(due) = rt.next_due().unwrap() else { break };
            clock.wait_until(due);
            assert_eq!(rt.deliver_next().unwrap(), Some(true), "{name}");
        }
        let got = rt.memory(&name).unwrap().unwrap();
        assert_eq!(got.configuration(), expected.configuration(), "{name}");
        assert_eq!(got.is_running(), expected.is_running(), "{name}");
        rt.store().remove(&name).unwrap();
        charts += 1;
        with_children += usize::from(stored_child);
    }
    assert!(charts == 159 && with_children > 20, "{charts} {with_children}");
}
