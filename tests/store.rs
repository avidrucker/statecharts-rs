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

/// The worker dies in the middle of an action, after the chart changed data and sent an event.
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

/// SQLite has one writer at a time, so there the others do wait.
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

/// A NUL character ends a text in Postgres. In data it is escaped, but not in an id.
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

/// Control: a failure that takes no time is tried again 100 ms later.
fn a_quick_failure_waits_the_retry_delay<D: Db>(db: &D) {
    assert_eq!(retry_after(db, "fast"), (0, Some(100)));
}

/// A failure 5 seconds into a delivery still waits the whole delay after it.
fn the_retry_delay_counts_from_the_failure<D: Db>(db: &D) {
    assert_eq!(retry_after(db, "slow"), (5_000, Some(5_100)));
}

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

/// SQLite itself waits for this lock.
#[cfg(feature = "sqlite")]
#[test]
fn control_opening_waits_for_an_exclusive_lock() {
    open_while_locked("EXCLUSIVE");
}

/// For this one it doesn't, when the file changes to write-ahead logging.
#[cfg(feature = "sqlite")]
#[test]
fn prove_opening_waits_for_a_write_lock() {
    open_while_locked("IMMEDIATE");
}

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

/// Each chart runs in memory, and in a database that is read back before every event.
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
