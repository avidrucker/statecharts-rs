//! The ECMAScript subset against real JavaScript.
//!
//! `control` tests pass with and without the fix they belong to; `prove` tests fail without it.
#![cfg(feature = "scxml")]
use serde_json::{json, Value};
use statecharts::*;
use std::{cell::RefCell, rc::Rc};

type Log = Rc<RefCell<Vec<(String, Value)>>>;

/// What an expression gives inside a running chart, or `None` if it is an error.
fn js(src: &str) -> Option<Value> {
    let chart = statechart()
        .data("n", 3)
        .data("s", "abc")
        .data("a", json!([1, 2, 3]))
        .data("o", json!({"k": 1}))
        .data("u", Value::Null)
        .child(state("x").on_entry(log("r", source(src))));
    let m = Machine::new(chart.build().unwrap()).with_execution_model(EcmaModel::default());
    let out = Log::default();
    let sink = out.clone();
    Session::builder(m)
        .on_effect(move |e| {
            if let Effect::Log { value, .. } = e {
                sink.borrow_mut().push((String::new(), value.clone()))
            }
        })
        .start()
        .unwrap();
    let v = out.borrow().first().map(|(_, v)| v.clone());
    v
}

fn all(cases: &[(&str, Value)]) {
    let wrong: Vec<_> = cases
        .iter()
        .filter(|(src, want)| js(src).as_ref() != Some(want))
        .map(|(s, w)| (s, w, js(s)))
        .collect();
    assert!(wrong.is_empty(), "(source, want, got): {wrong:?}");
}

fn errors(sources: &[&str]) {
    let wrong: Vec<_> = sources.iter().filter(|s| js(s).is_some()).map(|s| (s, js(s))).collect();
    assert!(wrong.is_empty(), "should be errors (NaN): {wrong:?}");
}

// ---- charAt
#[test]
fn control_positions_inside_and_after_the_text() {
    all(&[
        ("s.charAt(0)", json!("a")),
        ("s.charAt(2)", json!("c")),
        ("s.charAt(9)", json!("")),
        ("s.charAt()", json!("a")),
    ]);
}
#[test]
fn prove_negative_positions_give_nothing() {
    all(&[
        ("s.charAt(-1)", json!("")),
        ("s.charAt(-100)", json!("")),
        ("'é'.charAt(-1)", json!("")),
    ]);
}
#[test]
fn prove_fractions_are_cut() {
    all(&[
        ("s.charAt(2.5)", json!("c")),
        ("s.charAt(1.99)", json!("b")),
        ("s.charAt(-0.5)", json!("a")),
        ("s.charAt('1')", json!("b")),
    ]);
}

// ---- parseInt and parseFloat
#[test]
fn control_plain_numbers() {
    all(&[
        ("parseInt('12')", json!(12)),
        ("parseInt(' 4 ')", json!(4)),
        ("parseInt(2.9)", json!(2)),
        ("parseInt('-7')", json!(-7)),
        ("parseFloat('3.5')", json!(3.5)),
        ("parseFloat('1e2')", json!(100)),
        ("Number('')", json!(0)),
    ]);
    errors(&["parseInt('a')", "parseFloat('b')", "Number('12px')"]);
}
#[test]
fn prove_no_digits_is_not_zero() {
    errors(&[
        "parseInt('')",
        "parseFloat('')",
        "parseInt('  ')",
        "parseInt(true)",
        "parseInt('-')",
        "parseFloat('.')",
    ]);
}
#[test]
fn prove_parsing_stops_at_the_first_other_character() {
    all(&[
        ("parseInt('12px')", json!(12)),
        ("parseInt('1e2')", json!(1)),
        ("parseInt('3.9')", json!(3)),
        ("parseFloat('3.5em')", json!(3.5)),
        ("parseFloat('1.2.3')", json!(1.2)),
        ("parseFloat('2e')", json!(2)),
        ("parseFloat('0x1F')", json!(0)),
        ("parseInt('-12px')", json!(-12)),
    ]);
}
#[test]
fn prove_hex_and_radix() {
    all(&[
        ("parseInt('0x1F')", json!(31)),
        ("parseInt('1F', 16)", json!(31)),
        ("parseInt('101', 2)", json!(5)),
        ("parseInt('z', 36)", json!(35)),
    ]);
    errors(&["parseInt('9', 2)", "parseInt('1', 1)"]);
}

// ---- text as a number
#[test]
fn control_decimal_text() {
    all(&[
        ("1 < '2'", json!(true)),
        ("'10' == 10", json!(true)),
        ("'10' < 9", json!(false)),
        ("2 < 'abc'", json!(false)),
        ("'5' * '2'", json!(10)),
    ]);
}
#[test]
fn prove_hex_octal_and_binary_text() {
    all(&[
        ("1 < '0x1F'", json!(true)),
        ("31 == '0x1F'", json!(true)),
        ("Number('0b101')", json!(5)),
        ("Number('0o17')", json!(15)),
        ("'0X10' - 1", json!(15)),
    ]);
}
#[test]
fn prove_infinity_text() {
    all(&[("1 < 'Infinity'", json!(true)), ("1 > '-Infinity'", json!(true))]);
}
#[test]
fn control_signed_hex_is_not_a_number() {
    all(&[("1 < '+0x1F' || 1 >= '+0x1F'", json!(false))]);
}

// ---- arrays next to plain values
#[test]
fn control_arrays_next_to_arrays_and_text() {
    all(&[
        ("a == a", json!(true)),
        ("a + ''", json!("1,2,3")),
        ("a === '1,2,3'", json!(false)),
        ("[] ? 1 : 2", json!(1)),
    ]);
}
#[test]
fn prove_arrays_convert_like_javascript() {
    all(&[
        ("a == '1,2,3'", json!(true)),
        ("[5] == 5", json!(true)),
        ("[] == 0", json!(true)),
        ("[2] * 3", json!(6)),
        ("[10] > 9", json!(true)),
        ("a != '1,2,3'", json!(false)),
        ("[2] < '10'", json!(false)),
    ]);
}

// ---- very large and small numbers as text
#[test]
fn control_ordinary_numbers_as_text() {
    all(&[
        ("String(5)", json!("5")),
        ("String(2.5)", json!("2.5")),
        ("String(0.001)", json!("0.001")),
        ("'' + 123456789012", json!("123456789012")),
    ]);
}
#[test]
fn prove_large_and_small_numbers_as_text() {
    all(&[
        ("String(1e21)", json!("1e+21")),
        ("String(1e20)", json!("100000000000000000000")),
        ("String(0.000001)", json!("0.000001")),
        ("String(1.5e-7)", json!("1.5e-7")),
        ("String(-1e21)", json!("-1e+21")),
    ]);
}

// ---- Random expressions
/// `tools/ecma_gen.js` wrote the fixture with Node: `node tools/ecma_gen.js 1216 4000`. `FUZZ_FILE` names another.
///
/// NaN and infinity are errors here by design, so an error is accepted. A wrong value is not.
#[test]
fn prove_random_expressions_never_give_a_wrong_value() {
    let file = std::env::var("FUZZ_FILE").unwrap_or("tests/fixtures/ecma.jsonl".into());
    let text = std::fs::read_to_string(file).unwrap();
    let (mut same, mut rejected, mut wrong) = (0, 0, Vec::new());
    for line in text.lines() {
        let c: Value = serde_json::from_str(line).unwrap();
        let src = c["src"].as_str().unwrap();
        match js(src) {
            None => rejected += usize::from(c["ok"] == true && finite(&c["val"])),
            Some(v) if c["ok"] == true && near(&enc(&v), &c["val"]) => same += 1,
            Some(v) => wrong.push((src.len(), src.to_string(), c["val"].clone(), v)),
        }
    }
    wrong.sort_by_key(|w| w.0);
    println!(
        "same {same}, rejected although JavaScript has a value {rejected}, wrong {}",
        wrong.len()
    );
    assert!(wrong.is_empty(), "{} wrong, e.g. {:?}", wrong.len(), &wrong[..wrong.len().min(6)]);
    assert!(same > 20 * rejected.max(1) / 2, "too many rejected to mean anything: {rejected}");
}
fn finite(v: &Value) -> bool {
    match v {
        Value::Array(x) if x.len() == 2 && x[0] == "n" => x[1].is_number(),
        Value::Array(x) if x.len() == 2 && x[0] == "a" => {
            x[1].as_array().unwrap().iter().all(finite)
        }
        _ => true,
    }
}
fn enc(v: &Value) -> Value {
    match v {
        Value::Null => json!("undefined"),
        Value::Bool(b) => json!(["b", b]),
        Value::Number(n) => json!(["n", n.as_f64()]),
        Value::String(s) => json!(["s", s]),
        Value::Array(a) => json!(["a", a.iter().map(enc).collect::<Vec<_>>()]),
        Value::Object(_) => json!("object"),
    }
}
fn near(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            // serde_json reads decimals to within one unit in the last place
            let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
            (x - y).abs() <= x.abs() * 4e-16
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| near(p, q))
        }
        _ => a == b,
    }
}

// ---- W3C test 224
#[test]
fn control_w3c_224_the_generated_id_is_right_and_only_the_guard_is_unsupported() {
    let x = std::fs::read_to_string("tests/w3c/cases/test224.scxml").unwrap();
    let (a, b) = (x.find("<transition cond=").unwrap(), x.find("target=\"pass\"").unwrap());
    // The top-level final state that the session ended in.
    let state_after = |text: &str| {
        let s = Session::start(scxml::from_str(text).unwrap()).unwrap();
        s.memory().final_state().unwrap_or_default().to_string()
    };
    let with =
        |guard: &str| state_after(&format!("{}<transition cond=\"{guard}\" {}", &x[..a], &x[b..]));
    assert!(state_after(&x).contains("fail"));
    assert!(with("Var1.startsWith(Var2)").contains("pass"));
    assert!(
        with("Var1.startsWith('other.')").contains("fail"),
        "the rewritten guard can also say no"
    );
}

// ---- Long and deep expressions
// Before the fix the `prove` test ended the whole process: an overflowing stack can't be
// caught. It runs on a 2 MB stack, as a server's worker thread would.
fn on_a_worker<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new().stack_size(2 << 20).spawn(f).unwrap().join().unwrap()
}

#[test]
fn control_short_chains_and_shallow_nesting() {
    on_a_worker(|| {
        all(&[
            ("1 + 2 * 3 - 4", json!(3)),
            ("10 - 4 - 3", json!(3)),
            ("0 || 'x' && 'y'", json!("y")),
            ("1 && 0 || 2", json!(2)),
            ("0 && nope", json!(0)),
            ("1 || nope", json!(1)),
            ("1 + 1 == 2 && 3 > 2", json!(true)),
        ]);
        let deep = format!("{}1{}", "(".repeat(20), ")".repeat(20));
        all(&[(&deep, json!(1)), ("o.k", json!(1))]);
        errors(&[&format!("{}1{}", "(".repeat(100), ")".repeat(100))]);
    });
}

#[test]
fn prove_no_expression_overflows_the_stack() {
    on_a_worker(|| {
        let chain = |start: &str| format!("{start}{}", " + 1".repeat(1000));
        assert_eq!(js(&chain("1")), Some(json!(1001)));
        // A long chain inside a long chain, as deep as the nesting limit allows.
        let mut nested = chain("1");
        for _ in 0..20 {
            nested = chain(&format!("({nested})"));
        }
        assert_eq!(js(&nested), Some(json!(21001)));
        // Chains that do nest have a limit, which counts what is inside them.
        let long = |start: &str, n: usize| format!("({start}){}", ".concat([])".repeat(n));
        assert_eq!(js(&long("a", 40)), Some(json!([1, 2, 3])));
        assert_eq!(js(&long("a", 60)), None);
        assert_eq!(js(&long(&long("a", 40), 40)), None);
        // Each `.concat([])` adds two levels to the one of `a`, and the limit is 100.
        assert_eq!((js(&long("a", 49)).is_some(), js(&long("a", 50)).is_some()), (true, false));
        // What is inside an argument, an array or brackets counts as well.
        let inner = long("a", 40);
        for start in [format!("a.concat({inner})"), format!("[{inner}]"), format!("a[{inner}]")] {
            assert_eq!(js(&long(&start, 15)), None, "{start}");
        }
    });
}

// ---- Built-in functions
/// Every function the subset has, with the results of Node. `tools/ecma_builtins.js` writes the
/// file. Before the fix 18 of them were wrong, for instance because `indexOf` ignored where to start.
#[test]
fn prove_built_in_functions_match_node() {
    let calls = std::fs::read_to_string("tests/fixtures/ecma_builtins.jsonl").unwrap();
    let mut wrong = Vec::new();
    for line in calls.lines() {
        let (src, want): (String, Value) = serde_json::from_str(line).unwrap();
        let got = js(&src);
        if !got.as_ref().is_some_and(|g| near(g, &want)) {
            wrong.push((src, want, got));
        }
    }
    assert!(calls.lines().count() == 150 && wrong.is_empty(), "(source, Node, got): {wrong:#?}");
}

#[test]
fn control_calls_outside_the_subset_are_errors() {
    errors(&[
        "Math.abs()",
        "Math.abs('x')",
        "Math.pow(2)",
        "Math.sin(1)",
        "JSON.parse('1')",
        "Array.of(1)",
        "Object.keys(1)",
        "Object.values(o)",
        "s.repeat(2)",
        "a.push(4)",
        "n.toFixed(1)",
        "u.toString()",
        "nope(1)",
        "o.nope()",
        "s[0]()",
    ]);
}

#[test]
fn prove_text_is_not_cut_inside_a_character() {
    errors(&["'\u{1F600}x'.slice(1)", "'\u{1F600}x'[0]", "'\u{1F600}'.split('')"]);
    all(&[("'\u{1F600}x'.slice(0, 2)", json!("\u{1F600}"))]);
}

/// Known and documented: an object's keys are kept in alphabetical order.
#[test]
fn control_keys_are_sorted() {
    all(&[
        ("Object.keys({b: 1, a: 2})", json!(["a", "b"])),
        ("JSON.stringify({b: 1, a: 2})", json!("{\"a\":2,\"b\":1}")),
    ]);
}
