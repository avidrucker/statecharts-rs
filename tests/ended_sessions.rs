//! When a session ends it leaves all its states (SCXML Appendix D, exitInterpreter), as
//! fulcrologic/statecharts does.

use statecharts::*;

fn chart() -> Chart {
    statechart().child(state("a").on("go", "z")).child(final_state("z")).build().unwrap()
}

/// Rule: W3C SCXML Appendix D: a running session MUST be in its active states.
/// Given: a chart with state a and top-level final z.
/// When: the session starts.
/// Then: it is in a, and the configuration has 1 state.
/// Kind: standard
/// Catches: a change for ended sessions that also empties a running configuration (control
///   arm).
#[test]
fn control_a_running_session_is_in_its_states() {
    let s = Session::start(chart()).unwrap();
    assert!(s.in_state("a"));
    assert_eq!(s.configuration().len(), 1);
}

/// Rule: W3C SCXML Appendix D exitInterpreter. When a session ends, it MUST exit every active
///   state, so its configuration is empty (statecharts-py docs/open-questions.md, question 1).
/// Given: a session in a, where go targets the top-level final z.
/// When: go is sent.
/// Then: it is not running, the configuration is empty, and in_state("z") is false.
/// Kind: standard
/// Catches: an ended session that keeps its final state in its configuration.
#[test]
fn an_ended_session_is_in_no_state() {
    let mut s = Session::start(chart()).unwrap();
    s.send("go").unwrap();
    assert!(!s.is_running());
    assert!(s.configuration().is_empty());
    assert!(!s.in_state("z"));
}

/// Rule: W3C SCXML 3.7. Only a top-level <final> MUST end the session.
/// Given: outer > a, and final inner in outer; go moves a to inner.
/// When: go is sent.
/// Then: the session is running and in inner.
/// Kind: standard
/// Catches: any <final> treated as the end of the session.
#[test]
fn a_final_inside_a_compound_state_does_not_end_the_session() {
    let chart = statechart()
        .child(state("outer").child(state("a").on("go", "inner")).child(final_state("inner")))
        .build()
        .unwrap();
    let mut s = Session::start(chart).unwrap();
    s.send("go").unwrap();
    assert!(s.is_running() && s.in_state("inner"));
}

/// Rule: src/memory.rs: a snapshot MUST keep an ended session ended through JSON.
/// Given: a session that ended in z.
/// When: its snapshot goes to JSON and back.
/// Then: it equals the original: not running, with an empty configuration.
/// Kind: project
/// Catches: an ended session that comes back running, or with states, after JSON.
#[test]
fn an_ended_session_survives_a_snapshot() {
    let mut s = Session::start(chart()).unwrap();
    s.send("go").unwrap();
    let back: Snapshot =
        serde_json::from_str(&serde_json::to_string(&s.snapshot()).unwrap()).unwrap();
    assert_eq!(back, s.snapshot());
    assert!(!s.is_running() && s.configuration().is_empty());
}
