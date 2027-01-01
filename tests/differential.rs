//! Compares this engine with `statecharts-py` on random charts.
//!
//! The expected behavior was recorded by `tools/generate_differential.py`. Point
//! `DIFFERENTIAL_CASES` at a larger file made with that script to test more.
#![cfg(feature = "scxml")]

use serde::Deserialize;
use statecharts::{scxml, Effect, Machine, SendRequest, StartOptions, Step, WorkingMemory};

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

/// Rule: README.md, Tests: on the recorded random charts, this engine MUST reach the same
///   configuration, the same order of entries, exits and transition actions, and the same
///   running flag as statecharts-py, after every event.
/// Given: tests/fixtures/differential.json (80 charts), or the file DIFFERENTIAL_CASES names.
/// When: each chart starts and takes its events.
/// Then: after each step, states, trace and running equal the recorded ones.
/// Kind: project
/// Catches: any difference in selection, entry and exit order, or content order between the
///   two ports.
#[test]
fn same_behavior_as_the_python_port() {
    compare(&std::env::var("DIFFERENTIAL_CASES").unwrap_or_else(|_| fixture("differential.json")));
}

/// Rule: W3C SCXML 3.13, Appendix D: transition content MUST run in document order; these charts
///   reach different states when it does not.
/// Given: tests/fixtures/order_sensitive.json, charts where raised events and writes that do not
///   commute decide the next state; statecharts-py ran them in selection order and differed.
/// When: each chart starts and takes its events.
/// Then: after each step, states, trace and running equal the recorded ones.
/// Kind: standard
/// Catches: content run in selection order, even where the trace is not compared.
#[test]
fn same_states_where_the_order_of_content_matters() {
    compare(&fixture("order_sensitive.json"));
}

/// The time step that advances the clock, in the cases made with `--send`.
const TIME_STEP: &str = "+100";

/// Queued events, delivered by the same rule as in `tools/enumerate_differential.py`: after the start and after
/// each input, every due event, one at a time, earliest due first, ties in the order they were sent.
/// An `EndSession` effect drops what `MemoryQueue::end_session` drops: events for that session, and its own
/// delayed sends (an invoked child that ends or is cancelled). Delivery stops once the parent is not running.
#[derive(Default)]
struct Queue {
    now: u64,
    sent: u64,
    pending: Vec<(u64, u64, SendRequest)>,
}

impl Queue {
    fn apply(&mut self, effects: &[Effect]) {
        for effect in effects {
            match effect {
                Effect::Send(r) => {
                    self.pending.push((self.now + r.delay_ms, self.sent, r.clone()));
                    self.sent += 1;
                }
                Effect::Cancel { send_id, .. } => self
                    .pending
                    .retain(|(_, _, r)| r.event.send_id.as_deref() != Some(send_id.as_str())),
                Effect::EndSession { session } => self.pending.retain(|(_, _, r)| {
                    r.target != *session && !(r.source == *session && r.delay_ms > 0)
                }),
                _ => {}
            }
        }
    }

    /// Err when a step delivers more than 100 events: a loop, counted as a difference, not a crash.
    fn deliver_due(
        &mut self,
        machine: &Machine,
        mut memory: WorkingMemory,
    ) -> Result<WorkingMemory, String> {
        for _ in 0..100 {
            let next = (self.pending.iter().enumerate())
                .filter(|(_, (due, _, _))| *due <= self.now)
                .min_by_key(|(_, (due, sent, _))| (*due, *sent))
                .map(|(i, _)| i);
            let Some(i) = next else { return Ok(memory) };
            if !memory.is_running() {
                return Ok(memory);
            }
            let (_, _, request) = self.pending.remove(i);
            let step: Step = machine.step(&memory, request.event).unwrap();
            self.apply(&step.effects);
            memory = step.memory;
        }
        Err("more than 100 queued events in one step".into())
    }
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
        let mut queue = Queue::default();
        let start = machine.start(StartOptions::default()).unwrap();
        queue.apply(&start.effects);
        let mut memory = match queue.deliver_due(&machine, start.memory) {
            Ok(m) => m,
            Err(e) => {
                failures.push(format!("case {i}, start: {e}\n{}", case.xml));
                continue;
            }
        };
        let mut seen = 0;
        let events = std::iter::once(None).chain(case.events.iter().map(Some));
        for (event, expected) in events.zip(&case.steps) {
            match event {
                Some(e) if e == TIME_STEP => queue.now += 100,
                Some(e) => {
                    let step = machine.step(&memory, e.as_str()).unwrap();
                    queue.apply(&step.effects);
                    memory = step.memory;
                }
                None => {}
            }
            memory = match queue.deliver_due(&machine, memory) {
                Ok(m) => m,
                Err(e) => {
                    failures.push(format!("case {i}, {event:?}: {e}\n{}", case.xml));
                    break;
                }
            };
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
