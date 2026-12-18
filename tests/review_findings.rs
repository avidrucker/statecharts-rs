//! Findings of an independent review. Each has a `control_*` test, which passed before the
//! fix, and a `prove_*` test, which failed before it.
#![cfg(feature = "scxml")]

use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::Arc;

use statecharts::*;

fn doc(body: &str) -> String {
    format!("<scxml xmlns=\"http://www.w3.org/2005/07/scxml\" version=\"1.0\" {body}</scxml>")
}

/// Run an SCXML document until idle; return the session and every logged value.
fn run_xml(xml: &str) -> (Session, Vec<Value>) {
    let chart = scxml::from_str(xml).unwrap_or_else(|e| panic!("{e}"));
    let logs = Rc::new(RefCell::new(Vec::new()));
    let sink = logs.clone();
    let mut s = Session::builder(Arc::new(Machine::new(chart)))
        .clock(ManualClock::new())
        .on_effect(move |e| {
            if let Effect::Log { value, .. } = e {
                sink.borrow_mut().push(value.clone())
            }
        })
        .start()
        .unwrap();
    s.run_until_idle().unwrap();
    let out = logs.borrow().clone();
    (s, out)
}

/// Value of one expression (as `log` reports it), with `a = [1, 2, 3]` in scope.
fn js(src: &str) -> Value {
    let src = src.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;");
    let xml = doc(&format!(
        "initial='s'><datamodel><data id='a' expr='[1, 2, 3]'/></datamodel>
         <state id='s'><onentry><log expr=\"{src}\"/></onentry></state>"
    ));
    let (_, logs) = run_xml(&xml);
    logs.first().cloned().unwrap_or(json!("<<error>>"))
}

/// The values logged after running `script` with `o = {k: 1}` and `x = 5` declared.
fn after_script(script: &str, logs: &[&str]) -> Vec<Value> {
    let logs: String = logs.iter().map(|l| format!("<log expr=\"{l}\"/>")).collect();
    let xml = doc(&format!(
        "initial='s'><datamodel><data id='o' expr='({{k: 1}})'/><data id='x' expr='5'/>
         </datamodel>
         <state id='s'><onentry><script>{script}</script>{logs}</onentry></state>"
    ));
    run_xml(&xml).1
}

// ---- F1: array/string index coercion -------------------------------------------------
// Node: var a=[1,2,3]; [a[1], a['1'], '1' in a] -> [2, 2, true]
#[test]
fn control_numeric_index_and_numeric_text_index() {
    assert_eq!(js("a[1]"), json!(2));
    assert_eq!(js("a['1']"), json!(2));
    assert_eq!(js("'1' in a"), json!(true));
}

// Node: [a[true], a[''], a[' 1 '], true in a, '' in a, 'abc'[true], a['0x1']]
//   -> [undefined, undefined, undefined, false, false, undefined, undefined]
#[test]
fn prove_non_canonical_keys_are_not_array_indexes() {
    let got: Vec<Value> =
        ["a[true]", "a['']", "a[' 1 ']", "true in a", "'' in a", "'abc'[true]", "a['0x1']"]
            .iter()
            .map(|s| js(s))
            .collect();
    assert_eq!(
        got,
        vec![
            json!(null),
            json!(null),
            json!(null),
            json!(false),
            json!(false),
            json!(null),
            json!(null)
        ]
    );
}

// ---- F2: script assignment to o["a.b"] ------------------------------------------------
// Node: var o={k:1}; o["k"]=2; o.k -> 2
#[test]
fn control_bracket_assignment_with_plain_key() {
    assert_eq!(after_script("o[\"k\"] = 2", &["o.k"]), vec![json!(2)]);
}

// Node: var o={k:1}; o["a.b"]=1; [o["a.b"], typeof o.a] -> [1, "undefined"]
#[test]
fn prove_bracket_assignment_key_with_a_dot_is_one_key() {
    assert_eq!(
        after_script("o[\"a.b\"] = 1", &["o['a.b']", "typeof o.a"]),
        vec![json!(1), json!("undefined")]
    );
}

// ---- F3: `var x` without initializer resets an existing variable ----------------------
// Node: var x=5; var y=7; y -> 7
#[test]
fn control_var_with_initializer() {
    assert_eq!(after_script("var y = 7", &["y"]), vec![json!(7)]);
}

// Node: var x=5; var x; x -> 5   (SCXML B.2.2: one global ECMAScript scope)
#[test]
fn prove_var_without_initializer_keeps_the_value() {
    assert_eq!(after_script("var x", &["x"]), vec![json!(5)]);
}

// ---- F4: String.split with a negative limit --------------------------------------------
// Node: 'a,b'.split(',', 1) -> ["a"]
#[test]
fn control_split_positive_limit() {
    assert_eq!(js("'a,b'.split(',', 1)"), json!(["a"]));
}

// Node: 'a,b'.split(',', -1) -> ["a","b"]  (limit is ToUint32(-1) = 4294967295)
#[test]
fn prove_split_negative_limit_is_no_limit() {
    assert_eq!(js("'a,b'.split(',', -1)"), json!(["a", "b"]));
}

// ---- F5: <param> must override the child's <data> (W3C 6.4.3), also with late binding --
fn param_vs_data(binding: &str) -> Value {
    let xml = doc(&format!(
        "initial='p'><datamodel><data id='got' expr='0'/></datamodel>
        <state id='p'>
          <invoke id='kid'>
            <param name='x' expr='5'/>
            <content><scxml xmlns='http://www.w3.org/2005/07/scxml' version='1.0' binding='{binding}' initial='c'>
              <state id='c'>
                <datamodel><data id='x' expr='1'/></datamodel>
                <onentry><send target='#_parent' event='report'><param name='x' expr='x'/></send></onentry>
              </state>
            </scxml></content>
          </invoke>
          <transition event='report' target='done'><assign location='got' expr='_event.data.x'/></transition>
        </state>
        <state id='done'/>"
    ));
    let (s, _) = run_xml(&xml);
    assert!(s.in_state("done"), "{:?}", s.configuration());
    s.data()["got"].clone()
}

#[test]
fn control_param_overrides_data_with_early_binding() {
    assert_eq!(param_vs_data("early"), json!(5));
}

#[test]
fn prove_param_overrides_data_with_late_binding() {
    assert_eq!(param_vs_data("late"), json!(5));
}

// ---- F6: events from a cancelled invocation must be ignored (W3C 6.4.3) -----------------
fn cancelled_child(leave_first: bool) -> Session {
    let leave = if leave_first { "<onentry><send event='leave'/></onentry>" } else { "" };
    let xml = doc(&format!(
        "initial='p'>
        <state id='p'>
          {leave}
          <invoke id='kid'><content><scxml xmlns='http://www.w3.org/2005/07/scxml' version='1.0'>
            <state id='c'><onentry><send target='#_parent' event='hello'/></onentry></state>
          </scxml></content></invoke>
          <transition event='hello' target='got_in_p'/>
          <transition event='leave' target='q'/>
        </state>
        <state id='q'><transition event='hello' target='fail'/></state>
        <state id='got_in_p'/>
        <final id='fail'/>"
    ));
    run_xml(&xml).0
}

#[test]
fn control_event_from_live_child_is_processed() {
    let s = cancelled_child(false);
    assert!(s.in_state("got_in_p"), "{:?}", s.configuration());
}

#[test]
fn prove_event_from_cancelled_child_is_ignored() {
    let s = cancelled_child(true);
    assert!(s.in_state("q"), "processed an event of a cancelled child: {:?}", s.configuration());
}

// ---- F7: <final> directly inside <parallel> is accepted ---------------------------------
// SCXML 3.4.2: the children of <parallel> are onentry, onexit, transition, state, parallel,
// history, datamodel, invoke. No final.
#[test]
fn control_parallel_with_state_regions_loads() {
    let xml =
        doc("><parallel id='P'><state id='r1'><final id='f1'/></state><state id='r2'/></parallel>");
    assert!(scxml::from_str(&xml).is_ok());
}

#[test]
fn prove_final_directly_inside_parallel_is_refused_or_harmless() {
    // r2 never finishes, so the parallel must never be done.
    let xml = doc("initial='P'><parallel id='P'><final id='f'/><state id='r2'/>
           <transition event='done.state.P' target='early'/></parallel>
         <state id='early'/>");
    match scxml::from_str(&xml) {
        Err(_) => {}
        Ok(chart) => {
            let s = Session::builder(Arc::new(Machine::new(chart)))
                .clock(ManualClock::new())
                .start()
                .unwrap();
            assert!(!s.in_state("early"), "done.state.P raised with region r2 unfinished");
        }
    }
}

// ---- F8: stored memory deeper than serde_json's recursion limit -------------------------
#[cfg(feature = "sqlite")]
fn wrapped(times: usize) -> (bool, usize) {
    use statecharts::store::*;
    let chart = statechart()
        .data("x", Value::Null)
        .child(state("a").transition(
            on("wrap").run(assign("x", expr(|c: &Context<'_>| json!([c.get("x").cloned()])))),
        ))
        .build()
        .unwrap();
    let mut rt = Runtime::new(SqliteStore::in_memory().unwrap())
        .clock(ManualClock::new())
        .chart("c", Machine::new(chart))
        .max_attempts(1);
    let options = StartOptions { session_id: Some("s".into()), ..Default::default() };
    rt.start("c", options).unwrap();
    for _ in 0..times {
        rt.send("s", "wrap").unwrap();
    }
    rt.tick().unwrap();
    rt.send("s", "after").unwrap();
    rt.tick().unwrap();
    (rt.memory("s").is_ok(), rt.dead_letters().unwrap().len())
}

#[cfg(feature = "sqlite")]
#[test]
fn control_nested_data_survives_the_store() {
    assert_eq!(wrapped(100), (true, 0));
}

#[cfg(feature = "sqlite")]
#[test]
fn prove_deeper_nested_data_survives_the_store() {
    // Every `wrap` was accepted and saved; afterwards the session can be neither read nor
    // delivered to: each later event goes to the dead letters.
    assert_eq!(wrapped(130), (true, 0));
}

#[test]
fn control_snapshot_round_trip() {
    let chart = statechart().data("x", json!([[[1]]])).child(state("a")).build().unwrap();
    let s = Session::start(chart).unwrap();
    let text = serde_json::to_string(&s.snapshot()).unwrap();
    assert!(serde_json::from_str::<Snapshot>(&text).is_ok());
}

#[test]
fn prove_snapshot_round_trip_of_deep_data() {
    let mut deep = Value::Null;
    for _ in 0..130 {
        deep = json!([deep]);
    }
    let chart = statechart().data("x", deep).child(state("a")).build().unwrap();
    let s = Session::start(chart).unwrap();
    let text = serde_json::to_string(&s.snapshot()).unwrap();
    let back = serde_json::from_str::<Snapshot>(&text);
    assert!(back.is_ok(), "{:?}", back.err());
}

// ---- F9: stored `next_id` overflows ----------------------------------------------------
fn step_with_next_id(next_id: u64) -> std::thread::Result<Option<Value>> {
    let chart = statechart()
        .data("sid", Value::Null)
        .child(state("a").transition(on("go").run(send("t").delay(1000).id_location("sid"))))
        .build()
        .unwrap();
    let m = Machine::new(chart);
    let memory: WorkingMemory = serde_json::from_value(json!({
        "session_id": "s", "running": true, "configuration": ["a"],
        "data": {"sid": null}, "next_id": next_id
    }))
    .unwrap();
    catch_unwind(AssertUnwindSafe(|| {
        m.step(&memory, "go").ok().map(|step| step.memory.data()["sid"].clone())
    }))
}

#[test]
fn control_generated_id_from_stored_counter() {
    assert_eq!(step_with_next_id(5).unwrap(), Some(json!("send-6")));
}

#[test]
fn prove_stored_counter_at_max_does_not_panic() {
    assert!(step_with_next_id(u64::MAX).is_ok(), "stepping a stored memory panicked");
}

// ---- F10: a failing script discards the statements that ran before the failure -----------
// Node: var x=5; try { x = 1; y = missing } catch (e) {}; x -> 1
fn script_then_check_x(script: &str) -> Value {
    let xml = doc(&format!(
        "initial='s'><datamodel><data id='x' expr='5'/></datamodel>
         <state id='s'>
           <onentry><script>{script}</script></onentry>
           <transition event='error.execution' target='t'/>
         </state>
         <state id='t'><onentry><log expr='x'/></onentry></state>
         <state id='u'/>"
    ));
    let (_, logs) = run_xml(&xml);
    logs.first().cloned().unwrap_or(json!("<<no error>>"))
}

#[test]
fn control_script_error_is_reported() {
    assert_eq!(script_then_check_x("y = missing"), json!(5));
}

#[test]
fn prove_statements_before_a_script_error_take_effect() {
    assert_eq!(script_then_check_x("x = 1; y = missing"), json!(1));
}

// ---- Gaps that mutation testing found in the fixes above --------------------------------

/// A parent whose state `p` invokes a child that never finishes; `again` re-enters `p`, which
/// cancels the child and invokes a new one. With `id`, every child has that invoke id.
fn reinvoking(id: Option<&str>, agains: usize) -> Value {
    let id = id.map_or(String::new(), |i| format!("id='{i}'"));
    let xml = doc(&format!(
        "initial='p'><state id='p'>
          <invoke {id}><content><scxml xmlns='http://www.w3.org/2005/07/scxml' version='1.0'>
            <state id='c'/></scxml></content></invoke>
          <transition event='again' target='p'/>
        </state>"
    ));
    let chart = scxml::from_str(&xml).unwrap();
    let mut s =
        Session::builder(Arc::new(Machine::new(chart))).clock(ManualClock::new()).start().unwrap();
    for _ in 0..agains {
        s.send("again").unwrap();
        s.run_until_idle().unwrap();
    }
    serde_json::to_value(s.memory()).unwrap()["cancelled"].clone()
}

#[test]
fn a_session_remembers_its_last_16_cancelled_invocations() {
    let after = |n| reinvoking(None, n).as_array().map_or(0, Vec::len);
    assert_eq!((after(1), after(2), after(16), after(17), after(20)), (1, 2, 16, 16, 16));
}

/// The `cancelled` list of a session whose state invokes `job` of a type this engine doesn't
/// run itself, and is re-entered `agains` times.
fn reinvoking_a_service(agains: usize) -> Value {
    let xml = doc("initial='p'><state id='p'>
          <invoke id='job' type='http://example.com/service'/>
          <transition event='again' target='p'/>
        </state>");
    let chart = scxml::from_str(&xml).unwrap();
    let mut s =
        Session::builder(Arc::new(Machine::new(chart))).clock(ManualClock::new()).start().unwrap();
    for _ in 0..agains {
        s.send("again").unwrap();
        s.run_until_idle().unwrap();
    }
    serde_json::to_value(s.memory()).unwrap()["cancelled"].clone()
}

#[test]
fn a_service_invoked_again_is_no_longer_cancelled() {
    assert_eq!(reinvoking_a_service(3), Value::Null);
}

#[test]
fn an_id_invoked_again_is_no_longer_cancelled() {
    // `kid` was cancelled and at once invoked again, so its events count again.
    assert_eq!(reinvoking(Some("kid"), 3), Value::Null);
}

#[test]
fn quoted_keys_may_hold_quotes_and_backslashes() {
    assert_eq!(
        after_script(
            "o[\"a\\\"b\"] = 1; o[\"c\\\\d\"] = 2",
            &["o['a\\&quot;b']", "o['c\\\\d']", "typeof o.a"]
        ),
        vec![json!(1), json!(2), json!("undefined")]
    );
}

// Node: [a['+1'], a['01'], a['1'], a['00']] -> [undefined, undefined, 2, undefined]
#[test]
fn only_canonical_index_names_are_indexes() {
    let got: Vec<Value> =
        ["a['+1']", "a['01']", "a['1']", "a['00']"].iter().map(|s| js(s)).collect();
    assert_eq!(got, vec![json!(null), json!(null), json!(2), json!(null)]);
}

/// The value of `x` after it was set to `levels` arrays or objects, one inside the other.
fn nested(levels: usize, object: bool) -> Value {
    let mut v = json!(1);
    for _ in 0..levels {
        v = if object { json!({ "a": v }) } else { json!([v]) };
    }
    let chart = statechart().data("x", v).child(state("a")).build().unwrap();
    Session::start(chart).unwrap().data()["x"].clone()
}

#[test]
fn data_may_be_nested_100_levels_deep_not_101() {
    for object in [false, true] {
        assert!(!nested(100, object).is_null(), "100 levels, object: {object}");
        assert!(nested(101, object).is_null(), "101 levels, object: {object}");
    }
}
