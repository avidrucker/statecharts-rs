# statecharts (Rust)

W3C SCXML statecharts as plain Rust data. This is a port of Tony Kay's Clojure library
[`fulcrologic/statecharts`](https://github.com/fulcrologic/statecharts), and a sibling of
[`statecharts-py`](https://github.com/avidrucker/statecharts-py).

```rust
use statecharts::{on, state, statechart, Op, Session};

let chart = statechart()
    .data("n", 0)
    .child(state("idle").on("start", "working"))
    .child(
        state("working")
            .handle("inc", |c| Op::assign("n", c.get_i64("n").unwrap_or(0) + 1))
            .transition(on("done").target("idle").when(|c| c.get_i64("n") > Some(1))),
    )
    .build()?;

let mut s = Session::start(chart)?;
s.send("start")?.send("inc")?.send("inc")?.send("done")?;
assert!(s.in_state("idle"));
```

The crate is not on crates.io. Depend on it through git:

```toml
[dependencies]
statecharts = { package = "statecharts-rs", git = "https://github.com/avidrucker/statecharts-rs" }
```

## What it does

- Compound, parallel, final and history states, guards, eventless and internal transitions
- Executable content: scripts, `assign`, `raise`, `send`, `cancel`, `log`, `if`, `foreach`
- Delayed events, with a manual clock for tests
- Child charts through `invoke`, plus work that the host runs (HTTP calls, threads and so on)
- Sessions that can be stored as JSON and resumed, including live child charts and timers
- An SCXML loader with a subset of ECMAScript for expressions
- Mermaid and Graphviz output

## How it fits together

`Machine::step` is a pure function. It takes working memory and an event, and returns new
memory plus a list of `Effect`s such as "queue this event in 5 seconds". `Session` wraps it
with a queue and a clock.

| To change | Implement or use |
|---|---|
| How data is stored and validated | `DataModel` |
| How source text is evaluated | `ExecutionModel` |
| How events are queued | `EventQueue` |
| Where time comes from | `Clock` |
| Everything outside the algorithm | `Machine::step` and your own effect handling |

There is no async runtime. In an event loop, sleep until `Session::next_due` and then call
`Session::tick`.

## Sessions in a database

With the feature `sqlite` or `postgres`, `store::Runtime` keeps sessions, their child charts and
their timers in a database. Any number of processes may work on it:

```rust,ignore
let store = SqliteStore::open("orders.db")?; // or PostgresStore::new(client)?
let mut runtime = Runtime::new(store).chart("order", Machine::new(chart));
runtime.start("order", StartOptions { session_id: Some("order-1".into()), ..Default::default() })?;
runtime.send("order-1", "paid")?;
loop {
    runtime.tick()?; // deliver what is due
    std::thread::sleep(Duration::from_millis(200));
}
```

A session's events are delivered one at a time and in order. A crash loses nothing and changes
nothing twice. An event that fails five times moves to `dead_letters`.

## Examples

```sh
cargo run --example payment_flow       # retries, a timeout, a diagram
cargo run --example survive_restart    # store a session as JSON and resume it
cargo run --example run_scxml -- examples/traffic_light.scxml
```

## Tests

Every command (tests, lints, docs, the cross-checks, mutation testing) is a target in the `Makefile`:
`make help` lists them, and CI runs nothing else apart from installing tools. `make ci` runs what the CI test
job runs.

Every test says why it exists in a header: the rule and its source, Given, When, Then, and the
defect it catches. `TESTING.md` defines it, and CI checks it.

- **W3C suite:** 158 of the 159 mandatory automated ecmascript tests pass. Test 224 fails
  because its guard is an inline JavaScript function, which the expression subset lacks.
- **Clojure specs:** history, parallel, internal transition and document order specs, ported
  by hand from the original library.
- **Random charts:** `tools/generate_differential.py` builds random charts and records how
  `statecharts-py` runs them. This engine must match every configuration and the order of
  every entry, exit and transition action. 80 recorded charts run with `make test`. The
  original Clojure engine was run on the same 80 charts and gives the same results.
- **Mutation testing:** `tools/mutants.sh` plants one small bug at a time with
  [cargo-mutants](https://mutants.rs) 27.1.0 and checks that a test fails. The same code gives
  the same 1,180 bugs, in the same order. Of the 985 that compile, the tests catch 931. The other
  54 are listed in `tools/mutants-baseline.txt`, and a run reports any new ones. Everything takes
  a few hours on two cores, so the "mutation testing" workflow runs it on GitHub in 8 parts
  (under an hour), only when started by hand. `make mutants SHARD=2/8` runs a fixed part,
  `make mutants MUTANTS_ARGS="-f src/ecma.rs"` one file.

## Differences from the Clojure library

- An error in executable content skips the rest of its block, as SCXML requires. Call
  `Machine::continue_after_error` for the Clojure default.
- `assign` to an undeclared location is an error. Scripts may create new keys.
- Late data binding, `error.communication`, `_ioprocessors` and inline child charts are
  supported.
- Charts are validated when built: unknown targets, impossible target combinations and so on.

## Differences from JavaScript

- `null` and `undefined` are the same value. `NaN` and infinity are errors.
- The keys of an object are in alphabetical order, also in `Object.keys` and `JSON.stringify`.
- Text can't be cut in the middle of an emoji. That is an error.

Not ported: the Fulcro integration (routing, RAD, UI state), the visual simulator, multiplexed
invocations, the state-scoped data model, and the async processor.

## Differences from statecharts-py

- Child charts restart when their state is exited and entered again in one step, and an error
  while starting an invocation reaches the chart.
- Working memory stays serializable while child charts are running.
- `done.invoke.*` events carry the child's `done_data`.
- Stored sessions (`store`) deliver in one transaction on both databases. The Postgres backend
  there takes a lease instead, so an event can be delivered twice. Rows of one port can't be read
  by the other: both play the same scenarios (`tests/fixtures/storage_scenarios.json`), and that
  is what they share.
- A new session needs a new id, and an event for an unknown session is refused at once.

## License

MIT. The charts in `tests/w3c/cases` come from the W3C SCXML test suite, by way of
[alexzhornyak/SCXML-tutorial](https://github.com/alexzhornyak/SCXML-tutorial).
