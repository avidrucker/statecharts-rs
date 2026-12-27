//! The ECMAScript subset against real JavaScript.
//!
//! `control` tests pass with and without the fix they belong to; `prove` tests fail without it.
#![cfg(feature = "scxml")]
use serde_json::{json, Value};
use statecharts::*;
use std::{cell::RefCell, rc::Rc};

mod common;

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
/// Rule: W3C SCXML B.2; ECMA-262, String.prototype.charAt: charAt MUST give the character at a position, "" past the
///   end, and the first character without an argument.
/// Given: s = "abc".
/// When: s.charAt(0), s.charAt(2), s.charAt(9), s.charAt() are evaluated.
/// Then: "a", "c", "", "a".
/// Kind: standard
/// Catches: a fix for negative positions that breaks ordinary ones (control arm).
#[test]
fn control_positions_inside_and_after_the_text() {
    all(&[
        ("s.charAt(0)", json!("a")),
        ("s.charAt(2)", json!("c")),
        ("s.charAt(9)", json!("")),
        ("s.charAt()", json!("a")),
    ]);
}
/// Rule: W3C SCXML B.2; ECMA-262, String.prototype.charAt: a negative position MUST give "".
/// Given: s = "abc", and "é".
/// When: s.charAt(-1), s.charAt(-100), 'é'.charAt(-1) are evaluated.
/// Then: "" for each.
/// Kind: standard
/// Catches: negative positions counted from the end, as in Rust or Python.
#[test]
fn prove_negative_positions_give_nothing() {
    all(&[
        ("s.charAt(-1)", json!("")),
        ("s.charAt(-100)", json!("")),
        ("'é'.charAt(-1)", json!("")),
    ]);
}
/// Rule: W3C SCXML B.2; ECMA-262, String.prototype.charAt: the position MUST be converted to an integer by truncation
///   (ToIntegerOrInfinity), also from a string.
/// Given: s = "abc".
/// When: s.charAt(2.5), s.charAt(1.99), s.charAt(-0.5), s.charAt('1') are evaluated.
/// Then: "c", "b", "a", "b".
/// Kind: standard
/// Catches: positions rounded, or fractional ones treated as an error.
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
/// Rule: W3C SCXML B.2; ECMA-262: parseInt, parseFloat and Number MUST read plain numbers; text that is not a number
///   is NaN, which this subset reports as an error (README.md, Differences from JavaScript).
/// Given: the inputs in the table.
/// When: each is evaluated.
/// Then: 12, 4, 2, -7, 3.5, 100, 0; and errors for parseInt('a'), parseFloat('b') and
///   Number('12px').
/// Kind: standard
/// Catches: a fix for prefixes that breaks plain numbers (control arm).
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
/// Rule: W3C SCXML B.2; ECMA-262: parseInt and parseFloat of text with no digits MUST give NaN, an error here
///   (README.md, Differences from JavaScript), not 0.
/// Given: "", "  ", true, "-", "." to parseInt or parseFloat.
/// When: each is evaluated.
/// Then: each is an error.
/// Kind: standard
/// Catches: an empty digit string read as 0.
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
/// Rule: W3C SCXML B.2; ECMA-262: parseInt and parseFloat MUST read the longest valid prefix and ignore the rest.
/// Given: "12px", "1e2", "3.9", "3.5em", "1.2.3", "2e", "0x1F" (parseFloat), "-12px".
/// When: each is evaluated.
/// Then: 12, 1, 3, 3.5, 1.2, 2, 0, -12.
/// Kind: standard
/// Catches: parsing that rejects text after the number.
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
/// Rule: W3C SCXML B.2; ECMA-262, parseInt: "0x" MUST mean base 16, and a radix from 2 to 36 MUST be used; a digit
///   outside the radix, or radix 1, gives NaN (an error here).
/// Given: parseInt of '0x1F', ('1F', 16), ('101', 2), ('z', 36), ('9', 2), ('1', 1).
/// When: each is evaluated.
/// Then: 31, 31, 5, 35, and errors for the last two.
/// Kind: standard
/// Catches: the radix ignored, or 0x read as 0.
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
/// Rule: W3C SCXML B.2; ECMA-262: comparing or multiplying text with a number MUST convert the text to a number;
///   two texts compare as text.
/// Given: 1 < '2', '10' == 10, '10' < 9, 2 < 'abc', '5' * '2'.
/// When: each is evaluated.
/// Then: true, true, false, false, 10.
/// Kind: standard
/// Catches: a fix for hex text that breaks decimal text (control arm).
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
/// Rule: W3C SCXML B.2; ECMA-262, StringToNumber: text in hex, octal or binary notation MUST convert to its value.
/// Given: 1 < '0x1F', 31 == '0x1F', Number('0b101'), Number('0o17'), '0X10' - 1.
/// When: each is evaluated.
/// Then: true, true, 5, 15, 15.
/// Kind: standard
/// Catches: text converted with a decimal parser only.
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
/// Rule: W3C SCXML B.2; ECMA-262, StringToNumber: "Infinity" and "-Infinity" MUST convert to the infinities in a
///   comparison.
/// Given: 1 < 'Infinity' and 1 > '-Infinity'.
/// When: each is evaluated.
/// Then: true, true.
/// Kind: standard
/// Catches: "Infinity" converted to NaN.
#[test]
fn prove_infinity_text() {
    all(&[("1 < 'Infinity'", json!(true)), ("1 > '-Infinity'", json!(true))]);
}
/// Rule: W3C SCXML B.2; ECMA-262, StringToNumber: a sign before hex text ("+0x1F") MUST give NaN, so every
///   comparison with it is false.
/// Given: 1 < '+0x1F' || 1 >= '+0x1F'.
/// When: it is evaluated.
/// Then: false.
/// Kind: standard
/// Catches: a hex fix that also accepts a sign (control arm).
#[test]
fn control_signed_hex_is_not_a_number() {
    all(&[("1 < '+0x1F' || 1 >= '+0x1F'", json!(false))]);
}

// ---- arrays next to plain values
/// Rule: W3C SCXML B.2; ECMA-262: an array MUST equal itself, convert to its items joined by "," with +, never
///   strictly equal a string, and be truthy when empty.
/// Given: a = [1, 2, 3].
/// When: a == a, a + '', a === '1,2,3', [] ? 1 : 2 are evaluated.
/// Then: true, "1,2,3", false, 1.
/// Kind: standard
/// Catches: a fix for array conversion that breaks these (control arm).
#[test]
fn control_arrays_next_to_arrays_and_text() {
    all(&[
        ("a == a", json!(true)),
        ("a + ''", json!("1,2,3")),
        ("a === '1,2,3'", json!(false)),
        ("[] ? 1 : 2", json!(1)),
    ]);
}
/// Rule: W3C SCXML B.2; ECMA-262, IsLooselyEqual and ToPrimitive: an array next to a number or text MUST convert to
///   a primitive first.
/// Given: a == '1,2,3', [5] == 5, [] == 0, [2] * 3, [10] > 9, a != '1,2,3', [2] < '10'.
/// When: each is evaluated.
/// Then: true, true, true, 6, true, false, false.
/// Kind: standard
/// Catches: arrays compared by identity, or never equal to primitives.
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
/// Rule: W3C SCXML B.2; ECMA-262, Number::toString: ordinary numbers MUST be written in plain decimal.
/// Given: 5, 2.5, 0.001, 123456789012.
/// When: each is converted to text.
/// Then: "5", "2.5", "0.001", "123456789012".
/// Kind: standard
/// Catches: a fix for exponents that changes ordinary numbers (control arm).
#[test]
fn control_ordinary_numbers_as_text() {
    all(&[
        ("String(5)", json!("5")),
        ("String(2.5)", json!("2.5")),
        ("String(0.001)", json!("0.001")),
        ("'' + 123456789012", json!("123456789012")),
    ]);
}
/// Rule: W3C SCXML B.2; ECMA-262, Number::toString: numbers from 1e21 up, and below 1e-6, MUST be written with an
///   exponent; others in plain decimal.
/// Given: 1e21, 1e20, 0.000001, 1.5e-7, -1e21.
/// When: each is converted with String().
/// Then: "1e+21", "100000000000000000000", "0.000001", "1.5e-7", "-1e+21".
/// Kind: standard
/// Catches: Rust's float formatting, which differs at both ends.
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
/// Rule: W3C SCXML B.2; ECMA-262: random expressions MUST give the value Node gives, or an error where JavaScript
///   gives NaN or infinity (README.md, Differences from JavaScript).
/// Given: tests/fixtures/ecma.jsonl (from node tools/ecma_gen.js 1216 4000), or FUZZ_FILE.
/// When: each expression is evaluated.
/// Then: no value differs from Node's; and those that agree are more than 10 times as many as
///   those refused although JavaScript has a finite value.
/// Kind: standard
/// Catches: any wrong value in the operators the generator uses, or a subset that refuses so
///   much that the test means nothing.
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
/// Rule: W3C SCXML 6.4.1 (IRP test224); README.md, Tests: test224 fails only because its guard is
///   an inline JavaScript function; the generated invoke id MUST have the form the test checks.
/// Given: test224.scxml, and copies with the guard rewritten to Var1.startsWith(Var2) and to
///   Var1.startsWith('other.').
/// When: each runs.
/// Then: the original ends in fail; the first copy in pass; the second in fail.
/// Kind: standard
/// Catches: a wrong generated id hidden behind the known failure.
#[test]
fn control_w3c_224_the_generated_id_is_right_and_only_the_guard_is_unsupported() {
    let x = std::fs::read_to_string("tests/w3c/cases/test224.scxml").unwrap();
    let (a, b) = (x.find("<transition cond=").unwrap(), x.find("target=\"pass\"").unwrap());
    // The pass or fail state reached, with the chart wrapped in _root as the W3C test does, so
    // reaching it does not end the session (fulcrologic/statecharts' IRP README).
    let state_after = |text: &str| {
        let s =
            Session::start(scxml::from_str(&common::wrap_in_root(text).unwrap()).unwrap()).unwrap();
        s.configuration()
            .iter()
            .filter(|id| *id == "pass" || *id == "fail")
            .cloned()
            .collect::<String>()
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

/// Rule: W3C SCXML B.2; ECMA-262; src/expr.rs: ordinary chains and 20 levels of brackets MUST evaluate, with
///   short-circuit && and ||; 100 levels MUST be an error, on a 2 MB stack.
/// Given: 1 + 2 * 3 - 4, 10 - 4 - 3, 0 || 'x' && 'y', 1 && 0 || 2, 0 && nope, 1 || nope,
///   1 + 1 == 2 && 3 > 2; 20 and 100 nested brackets; o.k.
/// When: each is evaluated on a thread with a 2 MB stack.
/// Then: 3, 3, "y", 2, 0, 1, true; 1 for 20 levels; 1 for o.k; an error for 100 levels.
/// Kind: standard
/// Catches: a depth limit that breaks ordinary expressions (control arm).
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

/// Rule: src/expr.rs: an expression MUST NOT overflow a 2 MB stack: long chains MUST evaluate, and
///   nesting beyond 100 levels (counting what is inside arguments, arrays and brackets) MUST be
///   an error.
/// Given: 1 followed by 1000 "+ 1"; that chain nested 20 times inside such chains; (a) followed
///   by 40, 49, 50 or 60 .concat([]), and such chains inside arguments, arrays and brackets.
/// When: each is evaluated on a thread with a 2 MB stack.
/// Then: 1001; 21001; [1, 2, 3] for 40; an error for 60 and for 40 inside 40; 49 evaluates and
///   50 does not; each nested start with 15 more is an error.
/// Kind: project
/// Catches: a recursive parser whose stack overflow kills the process.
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
/// Rule: W3C SCXML B.2; ECMA-262: every built-in function of the subset MUST give the value Node gives.
/// Given: tests/fixtures/ecma_builtins.jsonl, 150 calls with Node's results (from
///   tools/ecma_builtins.js).
/// When: each call is evaluated.
/// Then: the file has 150 lines, and every value equals Node's.
/// Kind: standard
/// Catches: built-ins that ignore an argument, such as indexOf without its start position.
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

/// Rule: README.md, Differences from JavaScript: a call outside the subset MUST be an error, not
///   undefined or a guess.
/// Given: 15 calls: Math.abs() and ('x'), Math.pow(2), Math.sin, JSON.parse, Array.of,
///   Object.keys(1), Object.values, repeat, push, toFixed, u.toString, nope(1), o.nope(),
///   s[0]().
/// When: each is evaluated.
/// Then: each is an error.
/// Kind: project
/// Catches: a subset that answers calls it does not implement.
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

/// Rule: README.md, Differences from JavaScript: text MUST NOT be cut inside a character; such a
///   cut is an error.
/// Given: "😀x".
/// When: slice(1), [0], '😀'.split(''), and slice(0, 2) are evaluated.
/// Then: errors for the first three; "😀" for the last.
/// Kind: project
/// Catches: a cut inside a surrogate pair, which gives invalid text.
#[test]
fn prove_text_is_not_cut_inside_a_character() {
    errors(&["'\u{1F600}x'.slice(1)", "'\u{1F600}x'[0]", "'\u{1F600}'.split('')"]);
    all(&[("'\u{1F600}x'.slice(0, 2)", json!("\u{1F600}"))]);
}

/// Rule: README.md, Differences from JavaScript: an object's keys MUST be in alphabetical order,
///   also in Object.keys and JSON.stringify.
/// Given: {b: 1, a: 2}.
/// When: Object.keys and JSON.stringify are evaluated.
/// Then: ["a", "b"] and "{\"a\":2,\"b\":1}".
/// Kind: project
/// Catches: a change to insertion order without updating the documented difference.
#[test]
fn control_keys_are_sorted() {
    all(&[
        ("Object.keys({b: 1, a: 2})", json!(["a", "b"])),
        ("JSON.stringify({b: 1, a: 2})", json!("{\"a\":2,\"b\":1}")),
    ]);
}
