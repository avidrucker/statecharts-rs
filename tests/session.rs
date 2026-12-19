//! Behavior around the core algorithm: timers, invocations, persistence, errors.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use statecharts::*;

const SECOND: Duration = Duration::from_secs(1);

/// Records log actions as `label` strings.
fn logged(
    machine: impl Into<Arc<Machine>>,
    clock: &ManualClock,
) -> (Session, Rc<RefCell<Vec<String>>>) {
    let log = Rc::new(RefCell::new(Vec::new()));
    let sink = log.clone();
    let s = Session::builder(machine)
        .clock(clock.clone())
        .session_id("main")
        .on_effect(move |e| {
            if let Effect::Log { label: Some(l), .. } = e {
                sink.borrow_mut().push(l.clone());
            }
        })
        .start()
        .unwrap();
    (s, log)
}

fn note(label: &str) -> Action {
    log(label, Value::Null)
}

fn boom() -> Action {
    script(|_| Err::<(), _>(ExecError::new("boom")))
}

// ---- Timers ----------------------------------------------------------------

#[test]
fn delayed_events_fire_on_time_and_are_cancelled_on_exit() {
    let clock = ManualClock::new();
    let chart = statechart()
        .child(
            state("waiting")
                .send_after("t", SECOND * 5, "timeout")
                .on("timeout", "late")
                .on("ok", "done"),
        )
        .child(state("late"))
        .child(state("done").on("timeout", "late"))
        .build()
        .unwrap();
    let machine = Arc::new(Machine::new(chart));

    let mut s = Session::builder(machine.clone()).clock(clock.clone()).start().unwrap();
    clock.advance(Duration::from_millis(4999));
    assert_eq!(s.tick().unwrap(), 0);
    clock.advance(Duration::from_millis(1));
    assert_eq!(s.tick().unwrap(), 1);
    assert!(s.in_state("late"));

    let mut s = Session::builder(machine).clock(clock.clone()).start().unwrap();
    s.send("ok").unwrap();
    assert_eq!(s.next_due(), None);
    clock.advance(SECOND * 10);
    s.tick().unwrap();
    assert!(s.in_state("done"));
}

#[test]
fn the_system_clock_really_waits() {
    let chart = statechart()
        .child(state("a").send_after("t", Duration::from_millis(30), "go").on("go", "end"))
        .child(final_state("end"))
        .build()
        .unwrap();
    let begin = std::time::Instant::now();
    let mut s = Session::start(chart).unwrap();
    s.run_until_idle().unwrap();
    assert!(!s.is_running() && begin.elapsed() >= Duration::from_millis(29));
}

#[test]
fn sends_without_a_target_use_the_external_queue() {
    // The raised event is internal, so it overtakes the earlier send.
    let chart = statechart()
        .child(state("a").on_entry([send("sent").into(), raise("raised")]))
        .transition(on("sent").run(note("sent")))
        .transition(on("raised").run(note("raised")))
        .build()
        .unwrap();
    let (_, log) = logged(chart, &ManualClock::new());
    assert_eq!(*log.borrow(), ["raised", "sent"]);
}

// ---- Errors ----------------------------------------------------------------

fn failing_chart() -> Chart {
    statechart()
        .child(state("a").on_entry([boom(), note("same block")]).on_entry(note("next block")))
        .transition(on("error.execution").run(note("error")))
        .build()
        .unwrap()
}

#[test]
fn an_error_aborts_its_own_block_only() {
    let (_, log) = logged(failing_chart(), &ManualClock::new());
    assert_eq!(*log.borrow(), ["next block", "error"]);
}

#[test]
fn continue_after_error_matches_the_clojure_default() {
    let machine = Arc::new(Machine::new(failing_chart()).continue_after_error());
    let (_, log) = logged(machine, &ManualClock::new());
    assert_eq!(*log.borrow(), ["same block", "next block", "error"]);
}

#[test]
fn illegal_writes_are_errors() {
    for (location, why) in
        [("_event", "read-only"), ("_sessionid.x", "read-only"), ("nope", "not declared")]
    {
        let chart = statechart()
            .data("why", "")
            .child(state("a").on_entry(assign(location, 1)))
            .transition(assign_on(
                "error.execution",
                "why",
                expr(|c| c.event_data("message").cloned()),
            ))
            .build()
            .unwrap();
        let s = Session::start(chart).unwrap();
        let message = s.data()["why"].as_str().unwrap();
        assert!(message.contains(why), "{location}: {message}");
    }
}

#[test]
fn unreachable_and_malformed_targets_differ() {
    // Unreachable: error.communication, and the block goes on.
    // Malformed: error.execution, and the block stops.
    for (target, expected) in [
        ("#_scxml_gone", vec!["after", "error.communication"]),
        ("#_parent", vec!["after", "error.communication"]),
        ("!bad", vec!["error.execution"]),
    ] {
        let chart = statechart()
            .child(state("a").on_entry([send("x").target(target).into(), note("after")]))
            .transition(on("error.communication").run(note("error.communication")))
            .transition(on("error.execution").run(note("error.execution")))
            .build()
            .unwrap();
        assert_eq!(*logged(chart, &ManualClock::new()).1.borrow(), expected, "{target}");
    }
}

#[test]
fn endless_charts_are_reported_and_change_nothing() {
    let chart = statechart()
        .child(state("ok").on("go", "x"))
        .child(state("x").transition(eventless().target("y")))
        .child(state("y").transition(eventless().target("x")))
        .build()
        .unwrap();
    let mut s = Session::start(chart).unwrap();
    assert!(matches!(s.send("go"), Err(EngineError::DidNotSettle { .. })));
    assert!(s.in_state("ok"));
}

#[test]
fn a_failing_if_condition_counts_as_false() {
    let failing = || try_expr(|_| Err::<bool, _>("no".into()));
    let cases = [
        (vec![(Some(failing()), vec![note("then")])], vec!["after", "error"]),
        (
            vec![(Some(failing()), vec![note("then")]), (None, vec![note("else")])],
            vec!["else", "after", "error"],
        ),
        (
            vec![
                (Some(failing()), vec![note("then")]),
                (Some(true.into()), vec![note("elseif")]),
                (None, vec![note("else")]),
            ],
            vec!["elseif", "after", "error"],
        ),
        // An error inside the branch is different: it aborts the block.
        (vec![(None, vec![boom(), note("rest of branch")])], vec!["error"]),
    ];
    for (branches, expected) in cases {
        let chart = statechart()
            .child(state("a").on_entry([Action::If(branches), note("after")]))
            .transition(on("error.execution").run(note("error")))
            .build()
            .unwrap();
        assert_eq!(*logged(chart, &ManualClock::new()).1.borrow(), expected);
    }
}

// ---- Order ------------------------------------------------------------------

/// The order in which the content of transitions on `e` runs.
fn content_order(p: State) -> Vec<String> {
    let chart = statechart().child(p).build().unwrap();
    let (mut s, log) = logged(chart, &ManualClock::new());
    s.send("e").unwrap();
    let order = log.borrow().clone();
    order
}

/// The state reached when an ancestor and a region both act on `e`. The ancestor's
/// transition is written first or last.
fn reached(
    ancestor: Action,
    region: Action,
    ancestor_first: bool,
    exits: [Transition; 2],
) -> &'static str {
    let on_ancestor = on("e").run(ancestor);
    let r1 = state("r1").transition(on("e").run(region));
    let mut p = parallel("p");
    p = if ancestor_first {
        p.transition(on_ancestor).child(r1).child(state("r2"))
    } else {
        p.child(r1).transition(on_ancestor).child(state("r2"))
    };
    for t in exits {
        p = p.transition(t);
    }
    let chart =
        statechart().data("x", 3).child(p).child(state("A")).child(state("B")).build().unwrap();
    let mut s = Session::start(chart).unwrap();
    s.send("e").unwrap();
    ["A", "B"].into_iter().find(|id| s.in_state(id)).expect("neither A nor B was reached")
}

#[test]
fn the_order_of_content_can_decide_which_state_is_reached() {
    // Both raise an event, and the one handled first wins.
    let by_event = |first| {
        reached(
            raise("from-ancestor"),
            raise("from-region"),
            first,
            [on("from-ancestor").target("A"), on("from-region").target("B")],
        )
    };
    assert_eq!((by_event(true), by_event(false)), ("A", "B"));
    // Both write x, and an eventless guard reads it: 3 * 2 + 1 = 7, (3 + 1) * 2 = 8.
    let x = |c: &Context<'_>| c.get_i64("x").unwrap();
    let by_data = |first| {
        reached(
            assign("x", expr(move |c| x(c) * 2)),
            assign("x", expr(move |c| x(c) + 1)),
            first,
            [
                eventless().target("A").when(move |c| x(c) == 7),
                eventless().target("B").when(move |c| x(c) == 8),
            ],
        )
    };
    assert_eq!((by_data(true), by_data(false)), ("A", "B"));
}

#[test]
fn transition_content_runs_in_document_order() {
    let ancestor = || on("e").run(note("ancestor"));
    let region = |id: &str| state(id).transition(on("e").run(note(id)));
    // r1 selects its own transition before r2 selects the ancestor's.
    assert_eq!(
        content_order(parallel("p").transition(ancestor()).child(region("r1")).child(state("r2"))),
        ["ancestor", "r1"]
    );
    // A transition counts where it is written, also between children.
    assert_eq!(
        content_order(parallel("p").child(region("r1")).transition(ancestor()).child(state("r2"))),
        ["r1", "ancestor"]
    );
    assert_eq!(
        content_order(parallel("p").child(state("r1")).transition(ancestor()).child(region("r2"))),
        ["ancestor", "r2"]
    );
    assert_eq!(
        content_order(parallel("p").child(state("r1")).child(region("r2")).transition(ancestor())),
        ["r2", "ancestor"]
    );
}

// ---- Data ------------------------------------------------------------------

#[test]
fn late_binding_waits_for_entry_and_happens_once() {
    let chart = |binding| {
        statechart()
            .binding(binding)
            .child(state("a").on("go", "b"))
            .child(state("b").data("v", 42).on("back", "a").handle("set", |_| Op::assign("v", 1)))
            .build()
            .unwrap()
    };
    let early = Session::start(chart(Binding::Early)).unwrap();
    assert_eq!(early.data()["v"], 42);

    let mut late = Session::start(chart(Binding::Late)).unwrap();
    assert_eq!(late.data()["v"], Value::Null);
    late.send("go").unwrap();
    assert_eq!(late.data()["v"], 42);
    late.send("set").unwrap().send("back").unwrap().send("go").unwrap();
    assert_eq!(late.data()["v"], 1);
}

#[test]
fn foreach_if_and_start_data() {
    let chart = statechart()
        .data("items", json!([]))
        .data("sum", 0)
        .child(state("a").on_entry(foreach(
            expr(|c| c.get("items").cloned()),
            "item",
            [if_else(
                |c| c.get_i64("item") > Some(1),
                [assign("sum", expr(|c| c.get_i64("sum").unwrap() + c.get_i64("item").unwrap()))],
                [note("skipped")],
            )],
        )))
        .build()
        .unwrap();
    let s = Session::builder(chart).data("items", json!([1, 2, 3])).start().unwrap();
    assert_eq!(s.data()["sum"], 5);
}

#[test]
fn a_custom_data_model_can_reject_writes() {
    struct NoNegatives;
    impl DataModel for NoNegatives {
        fn apply(&self, store: &mut Data, op: &Op) -> Result<(), ExecError> {
            if matches!(op, Op::Assign(_, v) if v.as_i64() < Some(0) && v.is_i64()) {
                return Err("negative".into());
            }
            FlatDataModel.apply(store, op)
        }
    }
    let chart = statechart()
        .data("n", 1)
        .child(state("a").handle("set", |_| Op::assign("n", -1)).on("error.execution", "rejected"))
        .child(state("rejected"))
        .build()
        .unwrap();
    let mut s = Session::start(Arc::new(Machine::new(chart).with_data_model(NoNegatives))).unwrap();
    s.send("set").unwrap();
    assert!(s.in_state("rejected"));
    assert_eq!(s.data()["n"], 1);
}

#[test]
fn guards_and_choice() {
    let chart = statechart()
        .data("n", 0)
        .child(state("start").on("go", "pick"))
        .child(choice(
            "pick",
            [
                (
                    Box::new(|c: &Context<'_>| c.get_i64("n") > Some(10))
                        as Box<dyn Fn(&Context<'_>) -> bool + Send + Sync>,
                    "big",
                ),
                (Box::new(|c: &Context<'_>| c.get_i64("n") > Some(5)), "medium"),
            ],
            "small",
        ))
        .child(state("big"))
        .child(state("medium"))
        .child(state("small"))
        .build()
        .unwrap();
    let machine = Arc::new(Machine::new(chart));
    for (n, expected) in [(11, "big"), (6, "medium"), (5, "small")] {
        let mut s = Session::builder(machine.clone()).data("n", n).start().unwrap();
        s.send("go").unwrap();
        assert!(s.in_state(expected), "{n}");
    }
}

// ---- Invocations -----------------------------------------------------------

/// Counts down from `n`, reports to the parent, and finishes with a result.
fn countdown() -> Chart {
    statechart()
        .data("n", 2)
        .child(
            state("counting")
                .send_after("tick", SECOND, "tick")
                .on_exit(send("progress").target("#_parent").data(expr(|c| c.get_i64("n"))))
                .transition(
                    on("tick")
                        .target("counting")
                        .when(|c| c.get_i64("n") > Some(1))
                        .run(script(|c| Op::assign("n", c.get_i64("n").unwrap() - 1))),
                )
                .on("tick", "done")
                .on("hurry", "done"),
        )
        .child(final_state("done").done_data(json!("liftoff")))
        .build()
        .unwrap()
}

fn launcher() -> Chart {
    statechart()
        .data("seen", json!([]))
        .data("result", Value::Null)
        .child(state("idle").on("launch", "running"))
        .child(
            state("running")
                .invoke(Invoke::chart(countdown()).id("count").param("n", 3).param("extra", 1))
                .transition(on("progress").run(script(|c| {
                    let mut seen = c.get("seen").cloned().unwrap();
                    seen.as_array_mut().unwrap().push(c.event().unwrap().data.clone());
                    Op::assign("seen", seen)
                })))
                .transition(on("hurry").run(send("hurry").target("#_count")))
                .transition(
                    on("done.invoke.count")
                        .target("finished")
                        .run(assign("result", expr(|c| c.event().unwrap().data.clone()))),
                )
                .on("restart", "running")
                .on("abort", "idle"),
        )
        .child(state("finished"))
        .build()
        .unwrap()
}

#[test]
fn a_child_chart_runs_reports_and_finishes() {
    let mut s = Session::builder(launcher()).clock(ManualClock::new()).start().unwrap();
    s.send("launch").unwrap();
    let child = s.memory().child("count").unwrap();
    assert_eq!(child.data()["n"], 3);
    assert!(!child.data().contains_key("extra"), "undeclared params are ignored");
    s.run_until_idle().unwrap();
    assert!(s.in_state("finished"));
    assert_eq!(s.data()["seen"], json!([3, 2, 1]));
    assert_eq!(s.data()["result"], "liftoff");
    assert_eq!(s.memory().invocation_ids().count(), 0);
}

#[test]
fn a_parent_can_send_to_its_child() {
    let mut s = Session::builder(launcher()).clock(ManualClock::new()).start().unwrap();
    s.send("launch").unwrap().send("hurry").unwrap();
    assert!(s.in_state("finished"));
}

#[test]
fn leaving_the_state_stops_the_child_and_its_timers() {
    let mut s = Session::builder(launcher()).clock(ManualClock::new()).start().unwrap();
    s.send("launch").unwrap().send("abort").unwrap();
    assert!(s.memory().child("count").is_none());
    assert_eq!(s.next_due(), None);
    // What a cancelled child sends while exiting is ignored.
    assert_eq!(s.data()["seen"], json!([]));
}

#[test]
fn reentering_the_state_restarts_the_child() {
    let clock = ManualClock::new();
    let mut s = Session::builder(launcher()).clock(clock.clone()).start().unwrap();
    s.send("launch").unwrap();
    clock.advance(SECOND);
    s.tick().unwrap();
    assert_eq!(s.memory().child("count").unwrap().data()["n"], 2);
    s.send("restart").unwrap();
    assert_eq!(s.memory().child("count").unwrap().data()["n"], 3);
}

#[test]
fn grandchildren_are_routed_to_and_cleaned_up() {
    let wrap = |inner: Chart| {
        statechart().child(state("w").invoke(Invoke::chart(inner).id("inner"))).build().unwrap()
    };
    let clock = ManualClock::new();
    let chart = statechart()
        .child(state("on").invoke(Invoke::chart(wrap(countdown())).id("mid")).on("off", "off"))
        .child(state("off"))
        .build()
        .unwrap();
    let mut s = Session::builder(chart).clock(clock.clone()).start().unwrap();
    clock.advance(SECOND);
    s.tick().unwrap();
    let inner = |s: &Session| s.memory().child("mid").unwrap().child("inner").unwrap().clone();
    assert_eq!(inner(&s).data()["n"], 1);
    s.send("off").unwrap();
    assert_eq!(s.next_due(), None);
}

#[test]
fn failing_to_start_an_invocation_raises_an_error_at_once() {
    let bad = [
        (Invoke::host("nonsense", "x"), "error.execution"),
        (Invoke::src("unregistered"), "error.communication"),
        (Invoke::src("x").param("p", try_expr(|_| Err::<i64, _>("no".into()))), "error.execution"),
        (Invoke::src("x").namelist(["nope"]), "error.execution"),
    ];
    for (invoke, expected) in bad {
        let chart = statechart()
            .child(state("a").invoke(invoke.clone()).on(expected, "handled"))
            .child(state("handled"))
            .build()
            .unwrap();
        assert!(Session::start(chart).unwrap().in_state("handled"), "{invoke:?}");
    }
}

#[test]
fn charts_that_invoke_themselves_stop_at_a_limit() {
    let chart =
        || Arc::new(statechart().child(state("a").invoke(Invoke::src("self"))).build().unwrap());
    let machine = Machine::new(chart()).with_chart("self", chart());
    assert!(Session::start(Arc::new(machine)).unwrap().is_running());
}

#[test]
fn the_host_can_run_invocations() {
    let chart = statechart()
        .data("body", "")
        .child(
            state("loading")
                .invoke(Invoke::host("http", "https://example.com").id("get").param("retries", 2))
                .transition(
                    on("done.invoke.get")
                        .target("loaded")
                        .run(assign("body", expr(|c| c.event_data("body").cloned()))),
                )
                .on("cancel", "idle"),
        )
        .child(state("loaded"))
        .child(state("idle"))
        .build()
        .unwrap();
    let machine = Arc::new(Machine::new(chart).with_host_invocation("http"));
    let begin = || machine.start(StartOptions::default()).unwrap();

    let step = begin();
    let [Effect::StartInvocation { invoke_id, kind, src, params, .. }] = step.effects.as_slice()
    else {
        panic!("{:?}", step.effects)
    };
    assert_eq!((invoke_id.as_str(), kind.as_str()), ("get", "http"));
    assert_eq!((src, params), (&json!("https://example.com"), &json!({"retries": 2})));
    let reply = Event::done_invoke("get", json!({"body": "hi"}));
    let done = machine.step(&step.memory, reply).unwrap();
    assert!(done.memory.in_state("loaded"));
    assert_eq!(done.memory.data()["body"], "hi");
    assert_eq!(done.effects, [], "finished work is not stopped");

    let cancelled = machine.step(&begin().memory, "cancel").unwrap();
    assert!(matches!(cancelled.effects.as_slice(), [Effect::StopInvocation { .. }]));
}

// ---- Persistence -----------------------------------------------------------

#[test]
fn a_session_survives_json_with_a_live_child_and_timers() {
    let clock = ManualClock::new();
    let mut s = Session::builder(launcher()).clock(clock.clone()).start().unwrap();
    s.send("launch").unwrap();
    clock.advance(SECOND);
    s.tick().unwrap();
    let stored = serde_json::to_string(&s.snapshot()).unwrap();
    drop(s);

    // A new process builds the chart again.
    let snapshot: Snapshot = serde_json::from_str(&stored).unwrap();
    let mut s = Session::builder(launcher()).clock(clock).restore(snapshot);
    s.run_until_idle().unwrap();
    assert!(s.in_state("finished"));
    assert_eq!(s.data()["seen"], json!([3, 2, 1]));
}

#[test]
fn history_survives_json() {
    let chart = || {
        statechart()
            .child(
                state("p")
                    .child(history("h", "one"))
                    .child(state("one").on("next", "two"))
                    .child(state("two"))
                    .on("out", "off"),
            )
            .child(state("off").on("in", "h"))
            .build()
            .unwrap()
    };
    let mut s = Session::start(chart()).unwrap();
    s.send("next").unwrap().send("out").unwrap();
    let stored = serde_json::to_string(&s.snapshot()).unwrap();
    let mut s =
        Session::builder(chart()).restore::<MemoryQueue>(serde_json::from_str(&stored).unwrap());
    s.send("in").unwrap();
    assert!(s.in_state("two"));
}

#[test]
fn memory_from_another_chart_is_rejected() {
    let machine = |id: &str| Machine::new(statechart().child(state(id)).build().unwrap());
    let memory = machine("old").start(StartOptions::default()).unwrap().memory;
    assert_eq!(machine("new").step(&memory, "e"), Err(EngineError::UnknownState("old".into())));
}

#[test]
fn steps_are_pure() {
    let machine = Machine::new(launcher());
    let m0 = machine.start(StartOptions { session_id: Some("s".into()), ..Default::default() });
    let m0 = m0.unwrap().memory;
    let before = m0.clone();
    let (a, b) = (machine.step(&m0, "launch").unwrap(), machine.step(&m0, "launch").unwrap());
    assert_eq!(a, b);
    assert_eq!(m0, before);
}

#[test]
fn machines_can_be_shared_between_threads() {
    let machine = Arc::new(Machine::new(launcher()));
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let machine = machine.clone();
            std::thread::spawn(move || {
                let mut s = Session::builder(machine).clock(ManualClock::new()).start().unwrap();
                s.send("launch").unwrap().run_until_idle().unwrap();
                s.in_state("finished")
            })
        })
        .collect();
    assert!(threads.into_iter().all(|t| t.join().unwrap()));
}

// ---- Ending ----------------------------------------------------------------

#[test]
fn ending_runs_exit_content_and_reports_output() {
    let chart = statechart()
        .child(state("a").on_entry(send("never").delay(SECOND)).transition(on("end").target("end")))
        .child(final_state("end").done_data(json!({"code": 7})).on_exit(note("bye")))
        .build()
        .unwrap();
    let (mut s, log) = logged(chart, &ManualClock::new());
    s.send("end").unwrap();
    assert!(!s.is_running() && s.configuration().is_empty());
    assert_eq!(s.memory().final_state(), Some("end"));
    assert_eq!(s.memory().output(), &json!({"code": 7}));
    assert_eq!(*log.borrow(), ["bye"]);
    assert_eq!(s.next_due(), None);
    s.send("ignored").unwrap();
}

// ---- Validation ------------------------------------------------------------

#[test]
fn invalid_charts_are_rejected() {
    let a = || state("a").child(state("a1")).child(state("a2"));
    type Check = fn(&ChartError) -> bool;
    let invalid: Check = |e| matches!(e, ChartError::Invalid { .. });
    let outside: Check = |e| matches!(e, ChartError::TargetOutside { .. });
    let cases: Vec<(State, Check)> = vec![
        (statechart(), |e| *e == ChartError::Empty),
        (
            statechart().child(a()).child(state("a1")),
            |e| matches!(e, ChartError::DuplicateId(i) if i == "a1"),
        ),
        (statechart().child(a().on("e", "zzz")), |e| matches!(e, ChartError::UnknownTarget { .. })),
        (statechart().child(a().initial("b")).child(state("b")), outside),
        (statechart().child(a().child(history("h", "b"))).child(state("b")), outside),
        (statechart().child(a().transition(on("e").target("a1").target("a2"))), |e| {
            matches!(e, ChartError::ConflictingTargets { .. })
        }),
        (statechart().child(a().child(history("h", "i")).child(history("i", "h"))), invalid),
        (statechart().child(a().transition(eventless())), invalid),
        (statechart().child(final_state("f").child(state("x"))), invalid),
        (statechart().child(parallel("p").child(a()).initial("a")), invalid),
        (state("not a chart"), invalid),
    ];
    for (i, (root, check)) in cases.into_iter().enumerate() {
        let e = root.build().expect_err(&format!("case {i}"));
        assert!(check(&e), "case {i}: {e}");
    }
}

// ---- Rendering -------------------------------------------------------------

#[test]
fn diagrams() {
    let chart = statechart()
        .child(
            parallel("p")
                .child(state("left side").child(state("l1").on("e", "l2")).child(state("l2")))
                .child(state("r").transition(on("x").target("end").when(|_| true).label("a < b"))),
        )
        .child(final_state("end"))
        .build()
        .unwrap();
    assert_eq!(
        chart.to_mermaid(),
        "stateDiagram-v2
    state \"p\" as s1
    state \"left side\" as s2
    state \"l1\" as s3
    state \"l2\" as s4
    state \"r\" as s5
    state \"end\" as s6
    [*] --> s1
    state s1 {
        state s2 {
            [*] --> s3
            s3
            s4
        }
        --
        s5
    }
    s6
    s6 --> [*]
    s3 --> s4 : e
    s5 --> s6 : x [a #60; b]
"
    );
    let dot = chart.to_dot();
    assert!(dot.contains("subgraph cluster_1"));
    assert!(dot.contains("s5 -> s6 [label=\"x [a < b]\"];"), "{dot}");
}

// ---- Executable content ----------------------------------------------------

/// W3C 4.6 leaves the base to the data model; ECMAScript (B.2) and Rust count from 0.
#[test]
fn foreach_index_counts_from_zero() {
    let body = script(|c| {
        let mut seen = c.get("seen").unwrap().as_array().unwrap().clone();
        seen.push(json!([c.get("i"), c.get("item")]));
        Op::assign("seen", seen)
    });
    let chart = statechart()
        .child(state("a").data("seen", json!([])).on_entry(Action::Foreach {
            array: json!(["x", "y", "z"]).into(),
            item: "item".into(),
            index: Some("i".into()),
            content: vec![body],
        }))
        .build()
        .unwrap();
    let (s, _) = logged(Machine::new(chart), &ManualClock::new());
    assert_eq!(s.data()["seen"], json!([[0, "x"], [1, "y"], [2, "z"]]));
}

/// Reading JSON may by default be off by the last digit.
#[test]
fn numbers_survive_json_exactly() {
    let numbers = [227.08497622071621, 0.1 + 0.2, 1.0 / 3.0, 5e-324, f64::MAX];
    let chart = statechart().data("n", json!(numbers)).child(state("a")).build().unwrap();
    let mut random = 1u64;
    let s = Session::start(chart).unwrap();
    let text = serde_json::to_string(&s.snapshot()).unwrap();
    assert_eq!(serde_json::from_str::<Snapshot>(&text).unwrap(), s.snapshot());
    for _ in 0..10_000 {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        let n = (random >> 11) as f64 / 1e9;
        assert_eq!(serde_json::from_str::<Value>(&json!(n).to_string()).unwrap(), n);
    }
}
