//! The parts of the public API that no other test noticed when they were broken. Each
//! test here was checked against planted bugs: see the pull request that added it.

use std::time::Duration;

use statecharts::*;

const SECOND: Duration = Duration::from_secs(1);

fn begin(root: State) -> Session {
    Session::builder(root.build().unwrap()).clock(ManualClock::new()).start().unwrap()
}

// ---- Generated ids ---------------------------------------------------------

/// Rule: W3C SCXML 6.2.4, 6.3. Each generated send id MUST differ from the others in the
///   session, and a <cancel> with one of them MUST cancel only that send.
/// Given: state a sends one and two after 1 s with id_location first and second, then cancels
///   the id in first; both events are recorded.
/// When: the session runs until idle.
/// Then: first and second differ, and the recorded events are ["two"].
/// Kind: standard
/// Catches: ids that repeat, so cancelling one cancels both.
#[test]
fn generated_send_ids_differ_and_cancel_only_their_own_event() {
    let mut s = begin(
        statechart()
            .data("first", Value::Null)
            .data("second", Value::Null)
            .data("got", json!([]))
            .child(
                state("a")
                    .on_entry([
                        send("one").delay(1000).id_location("first").into(),
                        send("two").delay(1000).id_location("second").into(),
                        cancel(expr(|c| c.get("first").cloned())),
                    ])
                    .transition(on("one two").run(script(|c| {
                        let mut got = c.get("got").cloned().unwrap();
                        got.as_array_mut().unwrap().push(c.event().unwrap().name.clone().into());
                        Op::assign("got", got)
                    }))),
            ),
    );
    assert_ne!(s.data()["first"], s.data()["second"]);
    s.run_until_idle().unwrap();
    assert_eq!(s.data()["got"], json!(["two"]));
}

/// Rule: W3C SCXML 6.4.1. Generated invoke ids MUST be unique, have the form stateid.platformid,
///   and be stored at their id_location.
/// Given: state a invokes two children with id_location x and y.
/// When: the session starts.
/// Then: two invocations exist; their ids equal the values of x and y; both start with "a.".
/// Kind: standard
/// Catches: two invocations under one id, or ids in another form.
#[test]
fn generated_invocation_ids_differ() {
    let child = || statechart().child(state("c"));
    let invoke = |at: &str| Invoke::chart(child().build().unwrap()).id_location(at);
    let s = begin(
        statechart()
            .data("x", Value::Null)
            .data("y", Value::Null)
            .child(state("a").invoke(invoke("x")).invoke(invoke("y"))),
    );
    let ids: Vec<&str> = s.memory().invocation_ids().collect();
    assert_eq!(ids.len(), 2, "one took the other's id: {ids:?}");
    let mut stored = [s.data()["x"].as_str().unwrap(), s.data()["y"].as_str().unwrap()];
    stored.sort_unstable();
    assert_eq!(ids, stored);
    assert!(ids.iter().all(|id| id.starts_with("a.")), "W3C 6.4.1 wants stateid.platformid");
}

/// Rule: W3C SCXML 5.10 (_sessionid): every session MUST get its own id, which its expressions
///   can read.
/// Given: a chart that stores its session id in id on entry.
/// When: two sessions start.
/// Then: their ids differ, and each stored its own.
/// Kind: standard
/// Catches: a fixed or shared session id.
#[test]
fn sessions_get_different_ids_and_can_see_their_own() {
    let start = || {
        begin(
            statechart()
                .data("id", "")
                .child(state("a").on_entry(script(|c| Op::assign("id", c.session_id())))),
        )
    };
    let (a, b) = (start(), start());
    assert_ne!(a.memory().session_id(), b.memory().session_id());
    for s in [&a, &b] {
        assert_eq!(s.data()["id"], s.memory().session_id());
    }
}

// ---- Timers ----------------------------------------------------------------

/// Rule: src/session.rs, Session::next_due: next_due MUST give the due time of the earliest
///   pending event, and None when none waits.
/// Given: state a sends later after 3 s and sooner after 1 s, on a manual clock.
/// When: next_due is read; the session runs until idle; next_due is read again.
/// Then: Some(1000), then None.
/// Kind: project
/// Catches: the latest or first-queued time given instead of the earliest.
#[test]
fn next_due_is_the_earliest_waiting_event() {
    let mut s = begin(statechart().child(
        state("a").on_entry([send("later").delay(3000).into(), send("sooner").delay(1000).into()]),
    ));
    assert_eq!(s.next_due(), Some(1000));
    s.run_until_idle().unwrap();
    assert_eq!(s.next_due(), None);
}

/// Rule: src/session.rs, MemoryQueue: len, is_empty and next_due MUST describe the queue;
///   pop_due MUST release an event only when due, and events due together in the order pushed.
/// Given: an empty MemoryQueue.
/// When: a and b are pushed for 5 ms; pop_due runs at 4 and at 5.
/// Then: (0, true, None) before; (2, false, Some(5)) after the pushes; nothing at 4; a at 5;
///   then len 1.
/// Kind: project
/// Catches: an event released early, or ties released out of order.
#[test]
fn a_queue_counts_its_events_and_releases_one_exactly_when_due() {
    let request = |name: &str| SendRequest {
        event: Event::new(name),
        source: "s".into(),
        target: "s".into(),
        delay_ms: 5,
    };
    let mut q = MemoryQueue::default();
    assert_eq!((q.len(), q.is_empty(), q.next_due()), (0, true, None));
    q.push(5, request("a"));
    q.push(5, request("b"));
    assert_eq!((q.len(), q.is_empty(), q.next_due()), (2, false, Some(5)));
    assert!(q.pop_due(4).is_none());
    assert_eq!(q.pop_due(5).unwrap().event.name, "a", "ties keep their order");
    assert_eq!(q.len(), 1);
}

/// Rule: src/session.rs, Session::run_until_idle: once the session has ended, it MUST NOT wait
///   for events left in a host queue.
/// Given: a queue that keeps events when a session ends; a sends late after 60 s; end goes to
///   final z.
/// When: end is sent, and run_until_idle runs.
/// Then: next_due is still 60,000, and the clock is still at 0.
/// Kind: project
/// Catches: run_until_idle sleeping a minute for an event nobody will receive.
#[test]
fn idle_does_not_wait_for_a_host_queue_after_the_session_ended() {
    /// Keeps its events when a session ends, so `next_due` stays set.
    struct Keeps(MemoryQueue);
    impl EventQueue for Keeps {
        fn push(&mut self, due: u64, r: SendRequest) {
            self.0.push(due, r)
        }
        fn pop_due(&mut self, now: u64) -> Option<SendRequest> {
            self.0.pop_due(now)
        }
        fn next_due(&self) -> Option<u64> {
            self.0.next_due()
        }
        fn cancel(&mut self, session: &str, id: &str) {
            self.0.cancel(session, id)
        }
        fn end_session(&mut self, _: &str) {}
    }
    let chart = statechart()
        .child(state("a").on_entry(send("late").delay(60_000)).on("end", "z"))
        .child(final_state("z"))
        .build()
        .unwrap();
    let clock = ManualClock::new();
    let mut s = Session::builder(chart)
        .clock(clock.clone())
        .queue(Keeps(MemoryQueue::default()))
        .start()
        .unwrap();
    s.send("end").unwrap();
    s.run_until_idle().unwrap();
    assert_eq!(s.next_due(), Some(60_000));
    assert_eq!(clock.now_ms(), 0, "waited for an event that nobody receives");
}

// ---- Closures --------------------------------------------------------------

/// Rule: src/data.rs, Context: get_f64, get_bool and get_str MUST give values of their type, and
///   None for another type or a missing name; data() MUST give every item.
/// Given: f = 1.5, yes = true, no = false, text = "hi", seen = null.
/// When: an entry script reads them and stores what it got in seen.
/// Then: seen is [1.5, true, false, "hi", 5, [true, true, true, true]].
/// Kind: project
/// Catches: getters that convert between types, or miss items.
#[test]
fn closures_read_typed_values() {
    let s = begin(
        statechart()
            .data("f", 1.5)
            .data("yes", true)
            .data("no", false)
            .data("text", "hi")
            .data("seen", Value::Null)
            .child(state("a").on_entry(script(|c| {
                let wrong_types = [
                    c.get_f64("text").is_none(),
                    c.get_bool("f").is_none(),
                    c.get_str("yes").is_none(),
                    c.get_f64("missing").is_none(),
                ];
                Op::assign(
                    "seen",
                    json!([
                        c.get_f64("f"),
                        c.get_bool("yes"),
                        c.get_bool("no"),
                        c.get_str("text"),
                        c.data().len(),
                        wrong_types
                    ]),
                )
            }))),
    );
    assert_eq!(s.data()["seen"], json!([1.5, true, false, "hi", 5, [true, true, true, true]]));
}

/// Rule: src/data.rs, Op: a script MUST be able to return nothing, an array of Ops, or a Vec of
///   Ops, and every Op MUST be applied.
/// Given: a, b, c, d = 0; three scripts returning (), [a = 1, b = 2], vec![c = 3, d = 4].
/// When: the session starts.
/// Then: the data is {a: 1, b: 2, c: 3, d: 4}.
/// Kind: project
/// Catches: Ops dropped from one of the return types.
#[test]
fn scripts_may_return_nothing_one_or_several_changes() {
    let s = begin(statechart().data("a", 0).data("b", 0).data("c", 0).data("d", 0).child(
        state("x").on_entry(vec![
            script(|_| ()),
            script(|_| [Op::assign("a", 1), Op::assign("b", 2)]),
            script(|_| vec![Op::assign("c", 3), Op::assign("d", 4)]),
        ]),
    ));
    assert_eq!(json!(s.data()), json!({"a": 1, "b": 2, "c": 3, "d": 4}));
}

/// Rule: src/expr.rs, ClosuresOnly: source text without an execution model for it MUST raise
///   error.execution, and MUST NOT give null.
/// Given: v = "kept"; a assigns source "1 + 1" to v; error.execution sets error = true;
///   ClosuresOnly.
/// When: the session starts.
/// Then: the data is {v: "kept", error: true}.
/// Kind: project
/// Catches: source text that silently evaluates to null.
#[test]
fn source_text_without_an_execution_model_is_an_error() {
    let chart = statechart()
        .data("v", "kept")
        .data("error", false)
        .child(state("a").on_entry(assign("v", source("1 + 1"))))
        .transition(on("error.execution").run(assign("error", true)))
        .build()
        .unwrap();
    let s = Session::start(Machine::new(chart).with_execution_model(ClosuresOnly)).unwrap();
    assert_eq!(json!(s.data()), json!({"v": "kept", "error": true}));
}

/// Rule: src/data.rs, delete_path: deleting a path MUST remove only that part; a path that does
///   not exist MUST change nothing.
/// Given: {a: {k: 1, l: [10, 20, 30]}, b: 2}.
/// When: b, a.k, a.l[1], a.l[3], a.nope and nope.k are deleted, each from a fresh copy.
/// Then: b gone; k gone; 20 gone; and no change for the last three.
/// Kind: project
/// Catches: deleting more than the path, or failing on a missing one.
#[test]
fn deleting_a_path_removes_only_that_part() {
    let before = || json!({"a": {"k": 1, "l": [10, 20, 30]}, "b": 2}).as_object().unwrap().clone();
    for (path, want) in [
        ("b", json!({"a": {"k": 1, "l": [10, 20, 30]}})),
        ("a.k", json!({"a": {"l": [10, 20, 30]}, "b": 2})),
        ("a.l[1]", json!({"a": {"k": 1, "l": [10, 30]}, "b": 2})),
        ("a.l[3]", json!(before())),
        ("a.nope", json!(before())),
        ("nope.k", json!(before())),
    ] {
        let mut data = before();
        delete_path(&mut data, path).unwrap();
        assert_eq!(json!(data), want, "{path}");
    }
}

// ---- Sending and finishing -------------------------------------------------

/// Rule: W3C SCXML 6.2.4: a <send> with no event name, or to #_internal with a delay, MUST raise
///   error.execution and send nothing; to #_internal without a delay it MUST be delivered.
/// Given: state a sends "" or ("e" to #_internal with delay 1); error.execution sets error; and
///   a chart that sends e to #_internal with delay 0 (e -> b).
/// When: each session starts (the last one ticks once).
/// Then: error is true and nothing is due, for the first two; the last is in b.
/// Kind: standard
/// Catches: nameless events sent, or internal events queued with a delay.
#[test]
fn an_event_needs_a_name_and_an_internal_one_cannot_wait() {
    for bad in [send(""), send("e").target("#_internal").delay(1)] {
        let s = begin(
            statechart()
                .data("error", false)
                .child(state("a").on_entry(bad))
                .transition(on("error.execution").run(assign("error", true))),
        );
        assert_eq!(s.data()["error"], true);
        assert_eq!(s.next_due(), None);
    }
    let mut s = begin(
        statechart()
            .child(state("a").on_entry(send("e").target("#_internal").delay(0)).on("e", "b"))
            .child(state("b")),
    );
    s.tick().unwrap();
    assert!(s.in_state("b"), "without a delay it is fine");
}

/// Rule: W3C SCXML 6.4, 5.5, Appendix D (exitInterpreter, returnDoneEvent): when an invoked child
///   ends, the parent MUST get done.invoke.<id> with the done_data of the top-level final that
///   ended it, not of a final child of a compound state; a child that has not ended MUST send none.
/// Given: a parent in p invoking w, whose done.invoke.w goes to got and stores the event data in
///   result. Child 1: a, with final child inner (done_data "inner"), going on done.state.a to the
///   top-level final end (done_data "outer"). Child 2: only a and inner.
/// When: each parent starts.
/// Then: with child 1 the parent is in got and result is "outer"; with child 2 it stays in p and
///   result is null.
/// Kind: standard
/// Catches: done data taken from the first final state entered, or a done.invoke sent by a child
///   that has not ended.
#[test]
fn done_invoke_carries_the_done_data_of_the_top_level_final_state() {
    let parent_of = |child: State| {
        begin(
            statechart()
                .data("result", serde_json::Value::Null)
                .child(
                    state("p").invoke(Invoke::chart(child.build().unwrap()).id("w")).transition(
                        on("done.invoke.w")
                            .target("got")
                            .run(assign("result", expr(|c| c.event().unwrap().data.clone()))),
                    ),
                )
                .child(state("got")),
        )
    };
    let inner = || state("a").child(final_state("inner").done_data("inner"));
    let s = parent_of(
        statechart()
            .child(inner().on("done.state.a", "end"))
            .child(final_state("end").done_data("outer")),
    );
    assert!(s.in_state("got"));
    assert_eq!(s.data()["result"], "outer");
    let s = parent_of(statechart().child(inner()));
    assert!(s.in_state("p"));
    assert_eq!(s.data()["result"], serde_json::Value::Null);
}

/// Rule: src/machine.rs, host invocations: only done.invoke.<id> MUST finish a host invocation;
///   other events from it MUST NOT, so leaving the state still stops it.
/// Given: a invokes host job j; leave goes to b.
/// When: progress from j is processed and then leave; separately done.invoke.j and then leave.
/// Then: leaving gives 1 StopInvocation after progress, and 0 after done.invoke.j.
/// Kind: project
/// Catches: any event from the invocation marking it finished.
#[test]
fn only_the_hosts_done_event_finishes_its_invocation() {
    let chart = statechart()
        .child(state("a").invoke(Invoke::host("job", "x").id("j")).on("leave", "b"))
        .child(state("b"))
        .build()
        .unwrap();
    let m = Machine::new(chart).with_host_invocation("job");
    let started = m.start(StartOptions::default()).unwrap().memory;
    let stops = |event: Event| {
        let memory = m.step(&started, event).unwrap().memory;
        let left = m.step(&memory, "leave").unwrap();
        left.effects.iter().filter(|e| matches!(e, Effect::StopInvocation { .. })).count()
    };
    assert_eq!(stops(Event::new("progress").from_invocation("j")), 1, "still running");
    assert_eq!(stops(Event::done_invoke("j", Value::Null)), 0, "already finished");
}

/// Rule: src/machine.rs, Machine::max_steps: exactly max_steps microsteps MUST be allowed in one
///   macrostep, and one more MUST give DidNotSettle.
/// Given: an eventless transition that adds 1 to n while n < 5 (5 steps, and 1 that finds
///   nothing).
/// When: the machine starts with max_steps 6, and with 5.
/// Then: Ok with 6; DidNotSettle {limit: 5} with 5.
/// Kind: project
/// Catches: an off-by-one step limit.
#[test]
fn the_step_limit_is_exact() {
    let chart = || {
        statechart()
            .data("n", 0)
            .child(
                state("a").transition(
                    eventless()
                        .when(|c| c.get_i64("n") < Some(5))
                        .run(script(|c| Op::assign("n", c.get_i64("n").unwrap() + 1))),
                ),
            )
            .build()
            .unwrap()
    };
    // Five transitions, and one step that finds nothing left to do.
    assert!(Machine::new(chart()).max_steps(6).start(StartOptions::default()).is_ok());
    let stopped = Machine::new(chart()).max_steps(5).start(StartOptions::default());
    assert!(matches!(stopped, Err(EngineError::DidNotSettle { limit: 5 })));
}

/// Rule: W3C SCXML 6.4.2: an <invoke> MUST start when its arguments evaluate, and MUST NOT start
///   when a <param> fails.
/// Given: a invokes kid with param p = 1, and then with a param whose expression fails.
/// When: each session starts.
/// Then: 1 invocation, then 0.
/// Kind: standard
/// Catches: an invocation started with a failed param, or not started at all.
#[test]
fn an_earlier_error_does_not_stop_an_invocation() {
    let run = |param: Expr| {
        let child = statechart().data("p", 0).child(state("c")).build().unwrap();
        let s = begin(
            statechart().child(state("a").invoke(Invoke::chart(child).id("kid").param("p", param))),
        );
        let count = s.memory().invocation_ids().count();
        count
    };
    assert_eq!(run(1.into()), 1);
    assert_eq!(run(try_expr(|_| Err::<Value, _>(ExecError::new("boom")))), 0);
}

// ---- Charts ----------------------------------------------------------------

/// Rule: src/chart.rs, Chart::state_ids: ids MUST come in document order, parents before their
///   children.
/// Given: b with children z and history h, then a.
/// When: state_ids is listed.
/// Then: ["b", "z", "h", "a"].
/// Kind: project
/// Catches: ids listed by kind or alphabetically.
#[test]
fn state_ids_are_in_document_order() {
    let chart = statechart()
        .child(state("b").child(state("z")).child(history("h", "z")))
        .child(state("a"))
        .build()
        .unwrap();
    assert_eq!(chart.state_ids().collect::<Vec<_>>(), ["b", "z", "h", "a"]);
}

/// Rule: src/chart.rs: a state with an empty id MUST be named after its parent and its position.
/// Given: a with two children without ids.
/// When: the chart is built.
/// Then: the ids are ["a", "a.0", "a.1"].
/// Kind: project
/// Catches: two unnamed states that collide.
#[test]
fn states_without_an_id_are_named_after_their_place() {
    let chart = statechart().child(state("a").child(state("")).child(state(""))).build().unwrap();
    assert_eq!(chart.state_ids().collect::<Vec<_>>(), ["a", "a.0", "a.1"]);
}

/// Rule: W3C SCXML 3.7, 3.10, 5.5; src/builder.rs: building MUST fail, naming the rule, for an
///   invoke on a final state or the root, a final state with transitions, a history with two
///   defaults, and done_data outside a final state.
/// Given: one chart for each of those five.
/// When: each is built.
/// Then: each error contains its rule ("a final state cannot invoke", ...).
/// Kind: standard
/// Catches: invalid charts accepted, or errors that do not say what is wrong.
#[test]
fn misplaced_parts_are_rejected_with_the_rule() {
    let child = || Invoke::chart(statechart().child(state("c")).build().unwrap());
    let with_default = |t: Transition| {
        let mut h = history("h", "x");
        h = h.transition(t); // a second default
        statechart().child(state("a").child(state("x")).child(h))
    };
    for (root, reason) in [
        (statechart().child(final_state("f").invoke(child())), "a final state cannot invoke"),
        (statechart().child(state("a")).invoke(child()), "the root cannot invoke"),
        (statechart().child(final_state("f").on("e", "f")), "children or transitions"),
        (with_default(eventless().target("x")), "exactly one default transition"),
        (statechart().child(state("a").done_data(1)), "only a final state can have done_data"),
    ] {
        let e = root.build().expect_err(reason);
        assert!(e.to_string().contains(reason), "{e}");
    }
}

/// Rule: W3C SCXML 3.11. The targets of one transition MUST form a legal configuration: each
///   pair is nested, or in different regions of a parallel state.
/// Given: parallel p with regions l (l1, l2) and r (r1, r2); a transition on e from a.
/// When: it is built with [l2, r2], [r2, l2], [l, l2], [l2, l], [l2, l2]; and with [l1, l2],
///   [a, l1], [l2, r2, r1].
/// Then: the first five build; the last three give ConflictingTargets.
/// Kind: standard
/// Catches: target sets that would make an illegal configuration.
#[test]
fn several_targets_must_fit_together() {
    let p = || {
        parallel("p")
            .child(state("l").child(state("l1")).child(state("l2")))
            .child(state("r").child(state("r1")).child(state("r2")))
    };
    let build = |targets: &[&str]| {
        let t = targets.iter().fold(on("e"), |t, x| t.target(*x));
        statechart().child(state("a").transition(t)).child(p()).build()
    };
    for ok in [["l2", "r2"], ["r2", "l2"], ["l", "l2"], ["l2", "l"], ["l2", "l2"]] {
        assert!(build(&ok).is_ok(), "{ok:?}");
    }
    for bad in [&["l1", "l2"][..], &["a", "l1"], &["l2", "r2", "r1"]] {
        assert!(matches!(build(bad), Err(ChartError::ConflictingTargets { .. })), "{bad:?}");
    }
}

/// Rule: src/viz.rs: Mermaid and DOT output MUST mark shallow history as H, deep history as H*,
///   and final states, and draw parallel states dashed.
/// Given: a with x, history h and deep history d; final end; and a chart with parallel p.
/// When: to_mermaid and to_dot render them.
/// Then: the output contains each listed line, such as state "h (H)" as s3 and
///   s5 [label="end", peripheries=2], and style=dashed for p.
/// Kind: project
/// Catches: history kinds or final states drawn like plain states.
#[test]
fn diagrams_mark_history_and_final_states() {
    let chart = statechart()
        .child(state("a").child(state("x")).child(history("h", "x")).child(deep_history("d", "x")))
        .child(final_state("end"))
        .build()
        .unwrap();
    let mermaid = chart.to_mermaid();
    for line in ["state \"h (H)\" as s3", "state \"d (H*)\" as s4", "s5 --> [*]"] {
        assert!(mermaid.contains(line), "{line}\n{mermaid}");
    }
    let dot = chart.to_dot();
    for line in [
        "label=\"a\"; style=rounded;",
        "\n        s2 [label=\"x\"];",
        "s3 [label=\"H\", tooltip=\"h\", shape=circle];",
        "s4 [label=\"H*\", tooltip=\"d\", shape=circle];",
        "\n    s5 [label=\"end\", peripheries=2];",
    ] {
        assert!(dot.contains(line), "{line}\n{dot}");
    }
    let dashed = statechart().child(parallel("p").child(state("r"))).build().unwrap().to_dot();
    assert!(dashed.contains("label=\"p\"; style=dashed;"), "{dashed}");
}

/// Rule: src/session.rs, SystemClock: wait_until MUST return once the time has come, and at once
///   for a time in the past.
/// Given: the system clock.
/// When: it waits until 20 ms from now, and until 1 ms after the epoch.
/// Then: the clock has reached the time; the second wait takes less than 1 s.
/// Kind: project
/// Catches: a clock that returns early, or sleeps for a past time.
#[test]
fn the_system_clock_waits_until_the_given_time() {
    let due = SystemClock.now_ms() + 20;
    SystemClock.wait_until(due);
    assert!(SystemClock.now_ms() >= due);
    let before = std::time::Instant::now();
    SystemClock.wait_until(1); // long past
    assert!(before.elapsed() < SECOND);
}

// ---- SCXML and ECMAScript --------------------------------------------------

#[cfg(feature = "scxml")]
mod xml {
    use super::*;
    use statecharts::scxml::{from_str, LoadError};
    use std::error::Error;

    fn doc(body: &str) -> String {
        format!("<scxml xmlns='http://www.w3.org/2005/07/scxml' version='1.0' datamodel='ecmascript'>{body}</scxml>")
    }

    /// Rule: src/scxml.rs, LoadError: an XML or chart error MUST carry its cause as source(); an
    ///   unsupported element has none.
    /// Given: "<scxml" (broken XML); two states with id a; an unknown element.
    /// When: from_str loads each.
    /// Then: the first has a source; the second is Chart, and its source names "a"; the third has
    ///   no source.
    /// Kind: project
    /// Catches: errors that drop their cause.
    #[test]
    fn errors_name_their_cause() {
        assert!(from_str("<scxml").unwrap_err().source().is_some());
        let chart = from_str(&doc("<state id='a'/><state id='a'/>")).unwrap_err();
        assert!(matches!(chart, LoadError::Chart(_)));
        assert!(chart.source().unwrap().to_string().contains("\"a\""));
        assert!(from_str(&doc("<state><nope/></state>")).unwrap_err().source().is_none());
    }

    /// Rule: src/scxml.rs: documents nested more than 100 levels MUST be refused; many elements side
    ///   by side MUST NOT count toward the limit.
    /// Given: 99 and 101 nested states; 300 pairs of state > state side by side.
    /// When: from_str loads each.
    /// Then: Ok; Invalid; Ok.
    /// Kind: project
    /// Catches: a limit on the number of elements instead of depth.
    #[test]
    fn the_nesting_limit_counts_depth_only() {
        let deep = |n: usize| doc(&format!("{}{}", "<state>".repeat(n), "</state>".repeat(n)));
        assert!(from_str(&deep(99)).is_ok());
        assert!(matches!(from_str(&deep(101)), Err(LoadError::Invalid(_))));
        assert!(from_str(&doc(&"<state><state/></state>".repeat(300))).is_ok());
    }

    /// Rule: src/scxml.rs: a top-level <script> MUST
    ///   run at start; a <script> as a child of <state> is refused as unsupported.
    /// Given: a chart with data x and a top-level script x = 1; a chart with a script in a state.
    /// When: the first starts; the second is loaded.
    /// Then: x is 1; the second gives Unsupported.
    /// Kind: project
    /// Catches: a top-level script skipped, or a misplaced one ignored silently.
    #[test]
    fn a_script_runs_only_at_the_top() {
        let s = Session::start(
            from_str(&doc(
                "<datamodel><data id='x'/></datamodel><script>x = 1</script><state id='a'/>",
            ))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(s.data()["x"], 1);
        assert!(matches!(
            from_str(&doc("<state><script>x = 1</script></state>")),
            Err(LoadError::Unsupported(_))
        ));
    }

    /// Runs a script in a chart with some data, and returns the data, or `None` on an error.
    fn after(script: &str) -> Option<Value> {
        let chart = statechart()
            .data("a", json!([1, 2, 3]))
            .data("o", json!({"k": 1}))
            .data("n", 0)
            .data("failed", false)
            .child(state("s").on_entry(Action::ScriptSource(script.into())))
            .transition(on("error.execution").run(assign("failed", true)))
            .build()
            .unwrap();
        let m = Machine::new(chart).with_execution_model(EcmaModel::default());
        let mut data = json!(Session::start(m).unwrap().data());
        let failed = data.as_object_mut().unwrap().remove("failed");
        (failed == Some(false.into())).then_some(data)
    }

    /// Rule: src/ecma.rs: a script MUST assign only to existing array indexes and keys; other
    ///   targets MUST raise error.execution.
    /// Given: a = [1, 2, 3], o = {k: 1}, n = 0.
    /// When: a[1] = 9; o.k = 2 runs; o['k'] = 3 runs; and each of a[0.5] = 9, a[-1] = 9,
    ///   return = 1, function = 1, o[k] = 1.
    /// Then: a = [1, 9, 3], o.k = 2; o.k = 3; and an error for each of the last five.
    /// Kind: project
    /// Catches: assignments that invent keys or accept invalid targets.
    #[test]
    fn scripts_assign_to_existing_places_only() {
        let with = |a: Value, k: i64, n: i64| Some(json!({"a": a, "o": {"k": k}, "n": n}));
        assert_eq!(after("a[1] = 9; o.k = 2"), with(json!([1, 9, 3]), 2, 0));
        assert_eq!(after("o['k'] = 3"), with(json!([1, 2, 3]), 3, 0));
        for bad in ["a[0.5] = 9", "a[-1] = 9", "return = 1", "function = 1", "o[k] = 1"] {
            assert_eq!(after(bad), None, "{bad}");
        }
    }

    /// Rule: ECMA-262, automatic semicolon insertion: a line break MUST end a statement, also one
    ///   inside a block comment; without one, two statements on a line MUST be an error.
    /// Given: n = 4 and o.k = 5 separated by "; ", a newline, a block comment with a newline, a line
    ///   comment; and by nothing, or a comment without a newline.
    /// When: each script runs.
    /// Then: n = 4 and o.k = 5 for the first four; an error for the last two.
    /// Kind: standard
    /// Catches: comments that swallow the line break, or statements run together.
    #[test]
    fn statements_end_at_a_line_break_also_inside_a_comment() {
        let want = Some(json!({"a": [1, 2, 3], "o": {"k": 5}, "n": 4}));
        for sep in ["; ", "\n", " /* x\n y */ ", " // x\n"] {
            assert_eq!(after(&format!("n = 4{sep}o.k = 5")), want, "{sep:?}");
        }
        assert_eq!(after("n = 4 o.k = 5"), None);
        assert_eq!(after("n = 4 /* same line */ o.k = 5"), None);
    }

    /// Rule: src/expr.rs: an expression MUST have at most 1000 operators in a chain, and nesting MUST
    ///   be counted where it occurs, not added up.
    /// Given: n = 0 + 1 ... with 1000 and 1001 terms; (1) + repeated 200 times; 100 nested brackets.
    /// When: each script runs.
    /// Then: n = 1000; error; n = 200; error.
    /// Kind: project
    /// Catches: a limit off by one, or one that adds up separate brackets.
    #[test]
    fn expressions_have_length_and_depth_limits() {
        let n = |v: i64| Some(json!({"a": [1, 2, 3], "o": {"k": 1}, "n": v}));
        assert_eq!(after(&format!("n = 0{}", " + 1".repeat(1000))), n(1000));
        assert_eq!(after(&format!("n = 0{}", " + 1".repeat(1001))), None);
        // Nesting is counted at one place, not added up over the expression.
        assert_eq!(after(&format!("n = {}0", "(1) + ".repeat(200))), n(200));
        assert_eq!(after(&format!("n = {}1{}", "(".repeat(100), ")".repeat(100))), None);
    }

    /// Rule: ECMA-262: number literals in decimal, exponent and hex notation, comparisons, and loose
    ///   equality with null MUST give JavaScript's values.
    /// Given: 18 expressions such as 1.5e2, 0x1f, 1 <= 1, null == undefined, null == 0,
    ///   parseFloat('+1.5x'), String(1e21), [1, 2] + 'x'; and n = return, n = 1e, n = 1 2.
    /// When: each is assigned to n.
    /// Then: each gives its value in the table; the last three are errors.
    /// Kind: standard
    /// Catches: wrong literal parsing, or null loosely equal to 0 or "".
    #[test]
    fn literals_and_comparisons() {
        for (src, want) in [
            ("1.5e2", json!(150.0)),
            ("2e-1", json!(0.2)),
            ("2E+1", json!(20.0)),
            ("0x1f", json!(31)),
            ("1 <= 1", json!(true)),
            ("2 <= 1", json!(false)),
            ("null == undefined", json!(true)),
            ("1 === 1.0", json!(true)),
            ("null == 0", json!(false)),
            ("0 == null", json!(false)),
            ("null == ''", json!(false)),
            ("'x' == null", json!(false)),
            ("parseFloat('+1.5x')", json!(1.5)),
            ("parseFloat('1e+2')", json!(100.0)),
            ("String(1e21)", json!("1e+21")),
            ("String(100.5)", json!("100.5")),
            ("[1, 2] + 'x'", json!("1,2x")),
            ("'x' + [1, 2]", json!("x1,2")),
        ] {
            let got = after(&format!("n = {src}")).unwrap_or_else(|| panic!("{src} failed"));
            let same = match (got["n"].as_f64(), want.as_f64()) {
                (Some(x), Some(y)) => x == y,
                _ => got["n"] == want,
            };
            assert!(same, "{src}: {} but wanted {want}", got["n"]);
        }
        for bad in ["n = return", "n = 1e", "n = 1 2"] {
            assert_eq!(after(bad), None, "{bad}");
        }
    }
}
