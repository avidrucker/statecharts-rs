//! When a session ends it leaves all its states (SCXML Appendix D, exitInterpreter), as
//! fulcrologic/statecharts does. `final_state` names the top-level `<final>` that ended it.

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

/// Rule: src/memory.rs, final_state: final_state MUST be None while the session runs, and the
///   id of the top-level <final> that ended it afterwards.
/// Given: a session in a.
/// When: final_state is read, go enters z, and final_state is read again.
/// Then: None, then Some("z").
/// Kind: project
/// Catches: final_state not set when the configuration is emptied.
#[test]
fn an_ended_session_names_the_final_state_that_ended_it() {
    let mut s = Session::start(chart()).unwrap();
    assert_eq!(s.memory().final_state(), None);
    s.send("go").unwrap();
    assert_eq!(s.memory().final_state(), Some("z"));
}

/// Rule: W3C SCXML 3.7. Only a top-level <final> MUST end the session.
/// Given: outer > a, and final inner in outer; go moves a to inner.
/// When: go is sent.
/// Then: the session is running and in inner, and final_state is None.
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
    assert_eq!(s.memory().final_state(), None);
}

/// Rule: src/memory.rs, final_state: a snapshot MUST keep final_state through JSON.
/// Given: a session that ended in z.
/// When: its snapshot goes to JSON and back.
/// Then: it equals the original, and the JSON contains "final_state":"z".
/// Kind: project
/// Catches: final_state skipped by serde.
#[test]
fn the_final_state_survives_a_snapshot() {
    let mut s = Session::start(chart()).unwrap();
    s.send("go").unwrap();
    let back: Snapshot =
        serde_json::from_str(&serde_json::to_string(&s.snapshot()).unwrap()).unwrap();
    assert_eq!(back, s.snapshot());
    let text = serde_json::to_string(&s.snapshot()).unwrap();
    assert!(text.contains("\"final_state\":\"z\""), "{text}");
}
