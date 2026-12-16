//! Compares this engine with `statecharts-py` on random charts.
//!
//! The expected behavior was recorded by `tools/generate_differential.py`. Point
//! `DIFFERENTIAL_CASES` at a larger file made with that script to test more.
#![cfg(feature = "scxml")]

use serde::Deserialize;
use statecharts::{scxml, Machine, StartOptions, WorkingMemory};

#[derive(Deserialize)]
struct Case {
    xml: String,
    events: Vec<String>,
    steps: Vec<Expected>,
}

#[derive(Debug, Deserialize, PartialEq)]
struct Expected {
    states: Vec<String>,
    trace: String,
    running: bool,
}

fn observe(m: &WorkingMemory, seen: &mut usize) -> Expected {
    let trace = m.data()["T"].as_str().unwrap();
    let new = trace[*seen..].to_string();
    *seen = trace.len();
    let mut states: Vec<String> = m.configuration().iter().cloned().collect();
    states.sort();
    Expected { states, trace: new, running: m.is_running() }
}

#[test]
fn same_behavior_as_the_python_port() {
    compare(&std::env::var("DIFFERENTIAL_CASES").unwrap_or_else(|_| fixture("differential.json")));
}

/// Charts in which the order of transition content decides which states are reached.
/// Each one ended in a different state in `statecharts-py` while it ran that content in
/// selection order, so this fails if the order is wrong even where no trace is compared.
#[test]
fn same_states_where_the_order_of_content_matters() {
    compare(&fixture("order_sensitive.json"));
}

fn fixture(name: &str) -> String {
    format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))
}

fn compare(path: &str) {
    let cases: Vec<Case> = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut failures = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let machine = match scxml::from_str(&case.xml) {
            Ok(chart) => Machine::new(chart),
            Err(e) => {
                failures.push(format!("case {i}: {e}\n{}", case.xml));
                continue;
            }
        };
        let mut memory = machine.start(StartOptions::default()).unwrap().memory;
        let mut seen = 0;
        let events = std::iter::once(None).chain(case.events.iter().map(Some));
        for (event, expected) in events.zip(&case.steps) {
            if let Some(e) = event {
                memory = machine.step(&memory, e.as_str()).unwrap().memory;
            }
            let actual = observe(&memory, &mut seen);
            if actual != *expected {
                failures.push(format!(
                    "case {i}, {event:?}\n  python {expected:?}\n  rust   {actual:?}\n{}",
                    case.xml
                ));
                break;
            }
        }
    }
    println!("{} charts, {} differ", cases.len(), failures.len());
    assert!(failures.is_empty(), "{} differ, first:\n{}", failures.len(), failures[0]);
}
