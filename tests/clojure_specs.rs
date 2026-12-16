//! Specs ported by hand from the Clojure library, under the same names.
//!
//! Source: `src/test/com/fulcrologic/statecharts/algorithms/v20150901` in
//! <https://github.com/fulcrologic/statecharts> at commit 05953f7.

use statecharts::*;

fn start(root: State) -> Session {
    Session::start(root.build().unwrap()).unwrap()
}

/// Send events one by one and check which states are active after each.
#[track_caller]
fn check(s: &mut Session, steps: &[(&str, &[&str])]) {
    for (event, expected) in steps {
        if !event.is_empty() {
            s.send(*event).unwrap();
        }
        for id in *expected {
            assert!(s.in_state(id), "after {event:?}: {id} not in {:?}", s.configuration());
        }
    }
}

fn x_is(v: i64) -> impl Fn(&Context<'_>) -> bool {
    move |c| c.get_i64("x") == Some(v)
}

fn scale_x(by: i64) -> Action {
    assign("x", expr(move |c| c.get_i64("x").unwrap() * by))
}

/// Adds one to `x` on entry and on exit.
fn counting(s: State) -> State {
    let inc = || assign("x", expr(|c| c.get_i64("x").unwrap() + 1));
    s.on_entry(inc()).on_exit(inc())
}

mod history_spec {
    use super::*;

    #[test]
    fn history0() {
        let mut s = start(
            statechart().child(state("a").on("t1", "h")).child(
                state("b")
                    .initial("b1")
                    .child(history("h", "b2"))
                    .child(state("b1"))
                    .child(state("b2").on("t2", "b3"))
                    .child(state("b3").on("t3", "a")),
            ),
        );
        check(
            &mut s,
            &[("", &["a"]), ("t1", &["b2"]), ("t2", &["b3"]), ("t3", &["a"]), ("t1", &["b3"])],
        );
    }

    fn nested(h: State) -> Session {
        start(
            statechart().child(state("a").on("t1", "h")).child(
                state("b").initial("b1").child(h).child(
                    state("b1")
                        .child(state("b1.1"))
                        .child(state("b1.2").on("t2", "b1.3"))
                        .child(state("b1.3").on("t3", "a")),
                ),
            ),
        )
    }

    #[test]
    fn history1_deep() {
        check(
            &mut nested(deep_history("h", "b1.2")),
            &[("t1", &["b1.2"]), ("t2", &["b1.3"]), ("t3", &["a"]), ("t1", &["b1.3"])],
        );
    }

    #[test]
    fn history2_shallow() {
        check(
            &mut nested(history("h", "b1.2")),
            &[("t1", &["b1.2"]), ("t2", &["b1.3"]), ("t3", &["a"]), ("t1", &["b1.1"])],
        );
    }

    #[test]
    fn history3() {
        let region = |id: &str| {
            state(id)
                .child(state(format!("{id}1")).on("t2", format!("{id}2")))
                .child(state(format!("{id}2")))
        };
        let mut s = start(
            statechart().child(state("a").on("t1", "p").on("t4", "h")).child(
                parallel("p")
                    .child(deep_history("h", "b"))
                    .child(region("b"))
                    .child(region("c"))
                    .on("t3", "a"),
            ),
        );
        check(
            &mut s,
            &[("t1", &["b1", "c1"]), ("t2", &["b2", "c2"]), ("t3", &["a"]), ("t4", &["b2", "c2"])],
        );
    }

    /// `history4` and `history4b` differ only in how `t6` re-enters.
    fn history4_chart(t6: Transition) -> Session {
        start(
            statechart().child(state("a").on("t1", "p").transition(t6).on("t9", "hp")).child(
                parallel("p")
                    .child(deep_history("hp", "b"))
                    .child(
                        state("b")
                            .initial("hb")
                            .child(deep_history("hb", "b1"))
                            .child(
                                state("b1")
                                    .child(state("b1.1").on("t2", "b1.2"))
                                    .child(state("b1.2").on("t3", "b2")),
                            )
                            .child(
                                state("b2")
                                    .child(state("b2.1").on("t4", "b2.2"))
                                    .child(state("b2.2").on("t5", "a").on("t8", "a")),
                            ),
                    )
                    .child(
                        state("c")
                            .initial("hc")
                            .child(history("hc", "c1"))
                            .child(
                                state("c1")
                                    .child(state("c1.1").on("t2", "c1.2"))
                                    .child(state("c1.2").on("t3", "c2")),
                            )
                            .child(
                                state("c2")
                                    .child(state("c2.1").on("t4", "c2.2").on("t7", "c2.2"))
                                    .child(state("c2.2")),
                            ),
                    ),
            ),
        )
    }

    const HISTORY4: &[(&str, &[&str])] = &[
        ("", &["a"]),
        ("t1", &["b1.1", "c1.1"]),
        ("t2", &["b1.2", "c1.2"]),
        ("t3", &["b2.1", "c2.1"]),
        ("t4", &["b2.2", "c2.2"]),
        ("t5", &["a"]),
        ("t6", &["b2.2", "c2.1"]),
        ("t7", &["b2.2", "c2.2"]),
        ("t8", &["a"]),
        ("t9", &["b2.2", "c2.2"]),
    ];

    #[test]
    fn history4() {
        check(&mut history4_chart(on("t6").target("p")), HISTORY4);
    }

    #[test]
    fn history4b() {
        check(&mut history4_chart(on("t6").target("hb").target("hc")), HISTORY4);
    }

    #[test]
    fn history5() {
        let mut s = start(
            statechart()
                .child(
                    parallel("a")
                        .child(deep_history("ha", "b"))
                        .child(
                            parallel("b")
                                .child(
                                    parallel("c")
                                        .child(
                                            parallel("d")
                                                .child(
                                                    parallel("e")
                                                        .child(
                                                            state("i")
                                                                .child(state("i1").on("t1", "i2"))
                                                                .child(state("i2").on("t2", "l")),
                                                        )
                                                        .child(state("j")),
                                                )
                                                .child(state("h")),
                                        )
                                        .child(state("g")),
                                )
                                .child(
                                    state("f").child(state("f1").on("t1", "f2")).child(state("f2")),
                                ),
                        )
                        .child(state("k")),
                )
                .child(state("l").on("t3", "ha")),
        );
        check(
            &mut s,
            &[
                ("", &["i1", "j", "h", "g", "f1", "k"]),
                ("t1", &["i2", "j", "h", "g", "f2", "k"]),
                ("t2", &["l"]),
                ("t3", &["i2", "j", "h", "g", "f2", "k"]),
            ],
        );
    }

    #[test]
    fn history6() {
        let mut s = start(
            statechart()
                .data("x", 2)
                .child(state("a").on("t1", "h"))
                .child(
                    state("b")
                        .initial("b1")
                        .on_entry(scale_x(3))
                        .child(history("h", "b2"))
                        .child(state("b1"))
                        .child(state("b2").on_entry(scale_x(5)).on("t2", "b3"))
                        .child(state("b3").on_entry(scale_x(7)).on("t3", "a"))
                        .transition(on("t4").target("success").when(x_is(4410)))
                        .transition(on("t4").target("really-fail").when(x_is(1470)))
                        .on("t4", "fail"),
                )
                .child(state("success"))
                .child(state("fail"))
                .child(state("really-fail")),
        );
        check(
            &mut s,
            &[
                ("t1", &["b2"]),
                ("t2", &["b3"]),
                ("t3", &["a"]),
                ("t1", &["b3"]),
                ("t4", &["success"]),
            ],
        );
    }
}

mod internal_transitions_spec {
    use super::*;

    #[test]
    fn test0() {
        let mut s = start(
            statechart()
                .data("x", 0)
                .child(
                    counting(state("a"))
                        .child(state("a1"))
                        .child(state("a2").transition(on("t2").target("b").when(x_is(1))))
                        .transition(on("t1").target("a2").internal().when(x_is(1))),
                )
                .child(state("b").transition(on("t3").target("c").when(x_is(2))))
                .child(state("c")),
        );
        check(&mut s, &[("", &["a1"]), ("t1", &["a2"]), ("t2", &["b"]), ("t3", &["c"])]);
    }

    #[test]
    fn test1() {
        let mut s = start(
            statechart()
                .data("x", 0)
                .child(
                    counting(parallel("p"))
                        .child(
                            counting(state("a"))
                                .child(counting(state("a1")))
                                .child(
                                    counting(state("a2"))
                                        .transition(on("t2").target("c").when(x_is(5))),
                                )
                                .transition(on("t1").target("a2").internal().when(x_is(3))),
                        )
                        .child(state("b").child(state("b1")).child(state("b2"))),
                )
                .child(state("c").transition(on("t3").target("d").when(x_is(8))))
                .child(state("d")),
        );
        check(
            &mut s,
            &[("", &["a1", "b1"]), ("t1", &["a2", "b1"]), ("t2", &["c"]), ("t3", &["d"])],
        );
    }
}

mod parallel_specs {
    use super::*;

    /// A region `id` with children `id1` and `id2`; `t` is taken by the region or
    /// by its first child.
    fn region(id: &str, on_region: Option<&str>, on_child: Option<&str>) -> State {
        let with = |s: State, t: Option<&str>| match t {
            Some(t) => s.on("t", t),
            None => s,
        };
        with(state(id), on_region)
            .child(with(state(format!("{id}1")), on_child))
            .child(state(format!("{id}2")))
    }

    fn after_t(a: State, b: State) -> Session {
        let mut s = start(statechart().child(parallel("p").child(a).child(b)));
        s.send("t").unwrap();
        s
    }

    #[test]
    fn parallel_test1() {
        check(
            &mut after_t(region("a", None, Some("a2")), region("b", None, Some("b2"))),
            &[("", &["a2", "b2"])],
        );
    }

    #[test]
    fn parallel_test2() {
        let half = |s: &str, p: [&str; 2], leaves: [&str; 4]| {
            state(s)
                .child(parallel(p[0]).child(state(leaves[0])).child(state(leaves[1])).on("t", p[1]))
                .child(parallel(p[1]).child(state(leaves[2])).child(state(leaves[3])))
        };
        let mut s = start(statechart().child(
            parallel("p1").child(half("s1", ["p2", "p3"], ["s3", "s4", "s5", "s6"])).child(half(
                "s2",
                ["p4", "p5"],
                ["s7", "s8", "s9", "s10"],
            )),
        ));
        check(&mut s, &[("", &["s3", "s4", "s7", "s8"]), ("t", &["s5", "s6", "s9", "s10"])]);
    }

    #[test]
    fn more_parallel_region_self_transitions_reset_the_parallel() {
        // test2 and test2b: an external self-transition on a region exits the whole
        // parallel, so the region that comes first in document order wins.
        check(
            &mut after_t(region("a", Some("a"), None), region("b", None, Some("b2"))),
            &[("", &["a1", "b1"])],
        );
        check(
            &mut after_t(region("b", None, Some("b2")), region("a", Some("a"), None)),
            &[("", &["a1", "b2"])],
        );
        // test3 and test3b: the same for a region that targets its own child.
        check(
            &mut after_t(region("a", Some("a2"), None), region("b", Some("b2"), None)),
            &[("", &["a2", "b1"])],
        );
        check(
            &mut after_t(region("b", None, Some("b2")), region("a", Some("a2"), None)),
            &[("", &["a1", "b2"])],
        );
    }

    #[test]
    fn more_parallel_test10() {
        let mut s = start(
            statechart()
                .data("x", 0)
                .child(
                    counting(parallel("p"))
                        .child(counting(state("a")).transition(on("t1").target("a").when(x_is(2))))
                        .child(state("b"))
                        .transition(on("t2").target("c").when(x_is(6))),
                )
                .child(state("c").transition(on("t3").target("d").when(x_is(8))))
                .child(state("d")),
        );
        check(&mut s, &[("t1", &["a", "b"]), ("t2", &["c"]), ("t3", &["d"])]);
    }

    #[test]
    fn interrupt_test0_first_region_wins() {
        let mut s = start(
            statechart()
                .child(
                    parallel("b").child(state("c").on("t", "a1")).child(state("d").on("t", "a2")),
                )
                .child(state("a1"))
                .child(state("a2")),
        );
        check(&mut s, &[("t", &["a1"])]);
    }

    #[test]
    fn interrupt_test1_local_transition_blocks_later_exit() {
        let mut s = start(
            statechart()
                .child(
                    parallel("b")
                        .child(state("c").child(state("c1").on("t", "c2")).child(state("c2")))
                        .child(state("d").child(state("d1").on("t", "a1"))),
                )
                .child(state("a1")),
        );
        check(&mut s, &[("t", &["c2", "d1"])]);
    }

    #[test]
    fn interrupt_tests_10_to_13() {
        // Which of b1, b2, b and a handle `t`, where they go, and what is active after.
        type Case = ([Option<&'static str>; 4], &'static [&'static str]);
        let cases: [Case; 4] = [
            ([None, None, None, Some("c")], &["c1", "c2"]),
            ([Some("d"), Some("c"), None, None], &["d"]),
            ([Some("c"), Some("d"), None, None], &["c1", "c2"]),
            ([Some("c"), None, Some("d"), None], &["c1", "c2"]),
        ];
        for ([b1, b2, b, a], expected) in cases {
            let with = |s: State, t: Option<&str>| match t {
                Some(t) => s.on("t", t),
                None => s,
            };
            let mut s = start(
                statechart()
                    .child(
                        with(state("a"), a)
                            .child(
                                with(parallel("b"), b)
                                    .child(with(state("b1"), b1))
                                    .child(with(state("b2"), b2)),
                            )
                            .child(parallel("c").child(state("c1")).child(state("c2"))),
                    )
                    .child(state("d")),
            );
            check(&mut s, &[("", &["b1", "b2"]), ("t", expected)]);
        }
    }
}

mod hierarchy_document_order_spec {
    use super::*;

    #[test]
    fn inner_and_earlier_transitions_win() {
        for (first, expected) in [("a2", "a2"), ("b", "b")] {
            let mut s = start(
                statechart()
                    .child(
                        state("a")
                            .child(state("a1").on("t", first).on("t", "c"))
                            .child(state("a2"))
                            .on("t", "b"),
                    )
                    .child(state("b"))
                    .child(state("c")),
            );
            check(&mut s, &[("", &["a1"]), ("t", &[expected])]);
        }
    }
}
