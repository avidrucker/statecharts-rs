//! The parts of the public API that no other test noticed when they were broken. Each
//! test here was checked against planted bugs: see the pull request that added it.

use std::time::Duration;

use statecharts::*;

const SECOND: Duration = Duration::from_secs(1);

fn begin(root: State) -> Session {
    Session::builder(root.build().unwrap()).clock(ManualClock::new()).start().unwrap()
}

// ---- Generated ids ---------------------------------------------------------

/// W3C 6.2.4 and 6.4.1: a generated id differs from every other one in the session.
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

#[test]
fn next_due_is_the_earliest_waiting_event() {
    let mut s = begin(statechart().child(
        state("a").on_entry([send("later").delay(3000).into(), send("sooner").delay(1000).into()]),
    ));
    assert_eq!(s.next_due(), Some(1000));
    s.run_until_idle().unwrap();
    assert_eq!(s.next_due(), None);
}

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

/// Source text needs an execution model. Without one it is an error, not null.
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

/// Only a top-level final state gives the session its output.
#[test]
fn the_output_is_that_of_the_top_level_final_state() {
    let s = begin(
        statechart()
            .child(
                state("a").child(final_state("inner").done_data("inner")).on("done.state.a", "end"),
            )
            .child(final_state("end").done_data("outer")),
    );
    assert!(!s.is_running());
    assert_eq!(s.memory().output(), "outer");
}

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

/// Exactly `max_steps` steps are allowed.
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

/// A failing parameter cancels the invocation, also when other errors are waiting.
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

#[test]
fn state_ids_are_in_document_order() {
    let chart = statechart()
        .child(state("b").child(state("z")).child(history("h", "z")))
        .child(state("a"))
        .build()
        .unwrap();
    assert_eq!(chart.state_ids().collect::<Vec<_>>(), ["b", "z", "h", "a"]);
}

#[test]
fn states_without_an_id_are_named_after_their_place() {
    let chart = statechart().child(state("a").child(state("")).child(state(""))).build().unwrap();
    assert_eq!(chart.state_ids().collect::<Vec<_>>(), ["a", "a.0", "a.1"]);
}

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

/// Two targets fit together if one contains the other or they lie in parallel regions.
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

    #[test]
    fn errors_name_their_cause() {
        assert!(from_str("<scxml").unwrap_err().source().is_some());
        let chart = from_str(&doc("<state id='a'/><state id='a'/>")).unwrap_err();
        assert!(matches!(chart, LoadError::Chart(_)));
        assert!(chart.source().unwrap().to_string().contains("\"a\""));
        assert!(from_str(&doc("<state><nope/></state>")).unwrap_err().source().is_none());
    }

    /// The limit is on depth. Many elements next to each other are fine.
    #[test]
    fn the_nesting_limit_counts_depth_only() {
        let deep = |n: usize| doc(&format!("{}{}", "<state>".repeat(n), "</state>".repeat(n)));
        assert!(from_str(&deep(99)).is_ok());
        assert!(matches!(from_str(&deep(101)), Err(LoadError::Invalid(_))));
        assert!(from_str(&doc(&"<state><state/></state>".repeat(300))).is_ok());
    }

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

    #[test]
    fn scripts_assign_to_existing_places_only() {
        let with = |a: Value, k: i64, n: i64| Some(json!({"a": a, "o": {"k": k}, "n": n}));
        assert_eq!(after("a[1] = 9; o.k = 2"), with(json!([1, 9, 3]), 2, 0));
        assert_eq!(after("o['k'] = 3"), with(json!([1, 2, 3]), 3, 0));
        for bad in ["a[0.5] = 9", "a[-1] = 9", "return = 1", "function = 1", "o[k] = 1"] {
            assert_eq!(after(bad), None, "{bad}");
        }
    }

    #[test]
    fn statements_end_at_a_line_break_also_inside_a_comment() {
        let want = Some(json!({"a": [1, 2, 3], "o": {"k": 5}, "n": 4}));
        for sep in ["; ", "\n", " /* x\n y */ ", " // x\n"] {
            assert_eq!(after(&format!("n = 4{sep}o.k = 5")), want, "{sep:?}");
        }
        assert_eq!(after("n = 4 o.k = 5"), None);
        assert_eq!(after("n = 4 /* same line */ o.k = 5"), None);
    }

    #[test]
    fn expressions_have_length_and_depth_limits() {
        let n = |v: i64| Some(json!({"a": [1, 2, 3], "o": {"k": 1}, "n": v}));
        assert_eq!(after(&format!("n = 0{}", " + 1".repeat(1000))), n(1000));
        assert_eq!(after(&format!("n = 0{}", " + 1".repeat(1001))), None);
        // Nesting is counted at one place, not added up over the expression.
        assert_eq!(after(&format!("n = {}0", "(1) + ".repeat(200))), n(200));
        assert_eq!(after(&format!("n = {}1{}", "(".repeat(100), ")".repeat(100))), None);
    }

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
