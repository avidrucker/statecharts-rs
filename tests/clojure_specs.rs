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

    /// Rule: W3C SCXML 3.10 (ported from fulcrologic/statecharts history-spec history0). A shallow history MUST take its default
    ///   on the first entry, and restore the last active child on later ones.
    /// Given: a (t1 -> h) and b with shallow history h (default b2) and b1, b2 (t2 -> b3),
    ///   b3 (t3 -> a).
    /// When: t1, t2, t3, t1 are sent.
    /// Then: the session is in a, then b2, b3, a, and b3.
    /// Kind: standard
    /// Catches: history that always takes its default, or is not recorded on exit.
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

    /// Rule: W3C SCXML 3.10 (ported from fulcrologic/statecharts history1). A deep history MUST restore the atomic state that was
    ///   active, with its ancestors.
    /// Given: a (t1 -> h); b with deep history h (default b1.2) and b1 > b1.1, b1.2 (t2 -> b1.3),
    ///   b1.3 (t3 -> a).
    /// When: t1, t2, t3, t1 are sent.
    /// Then: the session is in b1.2, b1.3, a, and then b1.3.
    /// Kind: standard
    /// Catches: deep history that restores only b1, which enters b1.1.
    #[test]
    fn history1_deep() {
        check(
            &mut nested(deep_history("h", "b1.2")),
            &[("t1", &["b1.2"]), ("t2", &["b1.3"]), ("t3", &["a"]), ("t1", &["b1.3"])],
        );
    }

    /// Rule: W3C SCXML 3.10 (ported from fulcrologic/statecharts history2). A shallow history MUST restore only the direct child,
    ///   which is then entered by its own initial state.
    /// Given: the same chart with shallow history h (default b1.2).
    /// When: t1, t2, t3, t1 are sent.
    /// Then: the session is in b1.2, b1.3, a, and then b1.1.
    /// Kind: standard
    /// Catches: shallow history that restores deep descendants.
    #[test]
    fn history2_shallow() {
        check(
            &mut nested(history("h", "b1.2")),
            &[("t1", &["b1.2"]), ("t2", &["b1.3"]), ("t3", &["a"]), ("t1", &["b1.1"])],
        );
    }

    /// Rule: W3C SCXML 3.10, 3.4 (ported from fulcrologic/statecharts history3). A deep history of a parallel state MUST restore the
    ///   atomic states of every region.
    /// Given: a (t1 -> p, t4 -> h); parallel p with deep history h (default b) and regions b, c
    ///   (each x1 -> x2 on t2); t3 on p -> a.
    /// When: t1, t2, t3, t4 are sent.
    /// Then: b1 and c1; b2 and c2; a; then b2 and c2.
    /// Kind: standard
    /// Catches: parallel history that restores one region and resets the other.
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

    /// Rule: W3C SCXML 3.10 (ported from fulcrologic/statecharts history4). Deep and shallow histories inside parallel regions MUST
    ///   each restore what they record when p is entered again.
    /// Given: parallel p with deep history hp, region b (deep history hb, b1 and b2 with children)
    ///   and region c (shallow history hc, c1 and c2 with children); t6 targets p.
    /// When: t1 to t9 are sent.
    /// Then: the configurations listed in HISTORY4 (for example b2.2 and c2.1 after t6, since hc is
    ///   shallow).
    /// Kind: standard
    /// Catches: a deep history treated as shallow or the reverse, in nested regions.
    #[test]
    fn history4() {
        check(&mut history4_chart(on("t6").target("p")), HISTORY4);
    }

    /// Rule: W3C SCXML 3.10, 3.5 (ported from fulcrologic/statecharts history4b). A transition with two history targets, hb and hc,
    ///   MUST restore both, as entering p by its region histories does.
    /// Given: the same chart, with t6 targeting hb and hc.
    /// When: t1 to t9 are sent.
    /// Then: the same configurations as history4.
    /// Kind: standard
    /// Catches: a transition that restores only its first target.
    #[test]
    fn history4b() {
        check(&mut history4_chart(on("t6").target("hb").target("hc")), HISTORY4);
    }

    /// Rule: W3C SCXML 3.10 (ported from fulcrologic/statecharts history5). A deep history MUST restore atomic states through nested
    ///   parallel states.
    /// Given: parallel a with deep history ha; parallels b > c > d > e nested inside, with regions
    ///   i (i1, i2), j, h, g, f (f1, f2), k; t2 from i2 leaves for l; t3 targets ha.
    /// When: t1, t2, t3 are sent.
    /// Then: i1, j, h, g, f1, k at start; i2, f2 and the rest after t1; l after t2; i2, f2 and the
    ///   rest after t3.
    /// Kind: standard
    /// Catches: history recorded or restored only to some depth.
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

    /// Rule: W3C SCXML 3.10, 3.8 (ported from fulcrologic/statecharts history6). Restoring a history MUST run the entry actions of
    ///   the states entered, parent first, and only of those.
    /// Given: x = 2; b's entry triples x; b2's multiplies by 5; b3's by 7; t4 on b goes to success
    ///   when x = 4410, really-fail when x = 1470, else fail.
    /// When: t1, t2, t3, t1, t4 are sent.
    /// Then: b2, b3, a, b3, and then success (2 * 3 * 5 * 7 * 3 * 7 = 4410).
    /// Kind: standard
    /// Catches: entry actions of states that history skips, or skipped entry actions of b.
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

    /// Rule: W3C SCXML 3.5, 3.13 (ported from fulcrologic/statecharts internal-transitions-spec test0). An internal transition to a
    ///   descendant MUST NOT exit or enter its source state.
    /// Given: x = 0; a adds 1 to x on entry and exit; a has children a1, a2 and an internal t1 ->
    ///   a2 when x = 1; a2 has t2 -> b when x = 1; b has t3 -> c when x = 2.
    /// When: t1, t2, t3 are sent.
    /// Then: a1; a2 (x still 1); b (x 2, after a's exit); c.
    /// Kind: standard
    /// Catches: an internal transition handled as external, which counts a's exit and entry.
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

    /// Rule: W3C SCXML 3.5, 3.13 (ported from fulcrologic/statecharts test1). An internal transition inside a parallel region MUST
    ///   exit and enter only the states below its source.
    /// Given: x = 0; p, a, a1 and a2 each add 1 on entry and exit; a has an internal t1 -> a2 when
    ///   x = 3; a2 has t2 -> c when x = 5; c has t3 -> d when x = 8.
    /// When: t1, t2, t3 are sent.
    /// Then: a1 and b1; a2 and b1; c; d.
    /// Kind: standard
    /// Catches: an internal transition that exits a or p.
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

    /// Rule: W3C SCXML 3.4, 3.13 (ported from fulcrologic/statecharts parallel-spec test1). One event MUST take a transition in each
    ///   region that has one.
    /// Given: parallel p with regions a and b; t moves a1 to a2 and b1 to b2.
    /// When: t is sent.
    /// Then: the session is in a2 and b2.
    /// Kind: standard
    /// Catches: only the first region's transition taken.
    #[test]
    fn parallel_test1() {
        check(
            &mut after_t(region("a", None, Some("a2")), region("b", None, Some("b2"))),
            &[("", &["a2", "b2"])],
        );
    }

    /// Rule: W3C SCXML 3.4, 3.13 (ported from fulcrologic/statecharts parallel-spec test2). Transitions in nested parallel states MUST
    ///   each be taken by one event.
    /// Given: parallel p1 with s1 (parallels p2, p3) and s2 (parallels p4, p5); t moves p2 to p3
    ///   and p4 to p5.
    /// When: t is sent.
    /// Then: s3, s4, s7 and s8 at start; s5, s6, s9 and s10 after t.
    /// Kind: standard
    /// Catches: nested regions that miss the event.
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

    /// Rule: W3C SCXML 3.13, Appendix D removeConflictingTransitions (ported from fulcrologic/statecharts more-parallel-spec test2,
    ///   2b, 3, 3b). When transitions of two regions conflict, the one first in document order MUST
    ///   win; a region's external transition to itself or its child exits the whole parallel.
    /// Given: regions a and b, in both orders, where t is on region a (to a, or to a2) and on b1
    ///   or on region b (to b2).
    /// When: t is sent.
    /// Then: a1, b1; a1, b2; a2, b1; a1, b2, for the four cases.
    /// Kind: standard
    /// Catches: both transitions taken, or the later one kept.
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

    /// Rule: W3C SCXML 3.5, 3.13 (ported from fulcrologic/statecharts more-parallel-spec test10). An external self-transition of a
    ///   region MUST exit and enter that region only.
    /// Given: x = 0; p and a add 1 on entry and exit; a has t1 -> a when x = 2; p has t2 -> c when
    ///   x = 6; c has t3 -> d when x = 8.
    /// When: t1, t2, t3 are sent.
    /// Then: a and b; c; d.
    /// Kind: standard
    /// Catches: a self-transition of a region that also exits p, or does not exit a.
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

    /// Rule: W3C SCXML 3.13 (ported from fulcrologic/statecharts interrupt-spec test0). Of two conflicting transitions out of a
    ///   parallel state, the first in document order MUST be taken.
    /// Given: parallel b with regions c (t -> a1) and d (t -> a2).
    /// When: t is sent.
    /// Then: the session is in a1.
    /// Kind: standard
    /// Catches: the later region's transition taken.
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

    /// Rule: W3C SCXML 3.13 (ported from fulcrologic/statecharts interrupt-spec test1). A transition inside an earlier region MUST
    ///   preempt a later region's transition that would exit the parallel state.
    /// Given: parallel b with regions c (c1, t -> c2) and d (d1, t -> a1).
    /// When: t is sent.
    /// Then: the session is in c2 and d1.
    /// Kind: standard
    /// Catches: the exiting transition taken anyway.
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

    /// Rule: W3C SCXML 3.13 (ported from fulcrologic/statecharts interrupt-spec test10 to test13). Transitions MUST be selected from
    ///   the atomic state outward, and conflicts resolved in document order.
    /// Given: a > parallel b (b1, b2) and parallel c (c1, c2), and d; four cases of which of b1, b2,
    ///   b and a have t, and where to.
    /// When: t is sent in each.
    /// Then: c1 and c2; d; c1 and c2; c1 and c2.
    /// Kind: standard
    /// Catches: an ancestor's transition preferred to a descendant's, or the wrong conflict winner.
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

    /// Rule: W3C SCXML 3.13 (ported from fulcrologic/statecharts hierarchy-and-document-order spec). The innermost state's first
    ///   matching transition in document order MUST be taken.
    /// Given: a > a1 with t -> (a2 or b), then t -> c; a has t -> b.
    /// When: t is sent.
    /// Then: the session is in a2, or in b, as a1's first transition says.
    /// Kind: standard
    /// Catches: a later transition of a1, or a's own, taken instead.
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
