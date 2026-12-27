# Comparing the three engines

`crosscheck.sh` makes random charts and checks that statecharts-py, this crate and the
original Clojure library (fulcrologic/statecharts) run them the same way: the same states and
the same order of entries, exits and transition actions after every event.

Needs Python 3.10+, Rust, and Node 18+. The Clojure library runs on
[nbb](https://github.com/babashka/nbb) (pinned in `package.json`), so no JVM or Maven is needed.

    make oracle-deps
    make crosscheck PY=../statecharts-py CLJ=../statecharts COUNT=1000 SEED=101
    make crosscheck-order-sensitive PY=../statecharts-py CLJ=../statecharts COUNT=1000 SEED=202

Every command lives in the repo's `Makefile` (`make help`); the targets call `crosscheck.sh`. PY is a
statecharts-py checkout, CLJ a fulcrologic/statecharts checkout, COUNT how many charts, and SEED a seed. The same count and seed give the same charts. With `--order-sensitive`,
transitions also raise events and make writes that do not commute, and guards read them, so a
wrong order of actions changes the states that are reached.

In CI: Actions > cross-check engines > Run workflow (`.github/workflows/crosscheck.yml`). It runs
only when started by hand, with a count, a seed, and which statecharts-py and Clojure commits to
use; it runs the plain and the order-sensitive charts in parallel, and keeps `cases.json` and
`diffs.json` as an artifact when an engine differs.

To check every chart in a bounded class instead of random ones:

    make exhaustive PY=../statecharts-py CLJ=../statecharts BOUNDS="3 2 2 3" [SHARD=I/N] [FEATURES="--send ..."]
    make exhaustive-count PY=../statecharts-py BOUNDS="3 2 2 3" [FEATURES=...]

(at most 3 states, 2 events, 2 transitions; every sequence of 3 events; optionally shard I of N, from 0). In CI:
Actions > exhaustive cross-check. What is compared, what the classes contain and leave out, and what a passing
run proves: [EQUIVALENCE.md](EQUIVALENCE.md).

Regression cases (`regressions/cases.json`): fixed charts for bugs found here, each naming its bug, with
the steps statecharts-py records for them. CI (`oracle-regressions` in `.github/workflows/ci.yml`) replays them
on every PR:

    make oracle-regressions CLJ=../statecharts

To add one: add the chart to `regressions/record.py`, run `regressions/record.py ../statecharts-py >
regressions/cases.json`, and show it fail on the code with the bug and pass on the fix.

What it does:

1. `tools/generate_differential.py` makes the charts with statecharts-py and records each step.
2. `tests/differential.rs` replays them in this crate (`DIFFERENTIAL_CASES`).
3. `setup.py` copies the Clojure sources into the work directory and patches them to load on
   nbb. The patches touch no engine logic: macros are exposed to the interpreter, spec
   declarations are dropped, and exceptions the interpreter wraps are unwrapped. `stubs/` stands
   in for timbre, guardrails and fulcro-spec.
4. `diff.cljs` replays the charts on the sync Clojure engine and compares each step.
5. `diff_async.cljs` compares the Clojure async engine, plain and with every expression
   returning a promise, with its sync engine. This is the slow part: about 10 minutes per
   1,000 charts on two cores. Set `ORACLE_PROGRESS=1` to print each chart's number.

The script exits non-zero when any engine differs. `diffs.json` in the work directory (printed
at the start; set `WORK` to choose it) lists the Clojure differences.

## Checking that it can fail

A comparison that can't fail proves nothing. To see this one fail, corrupt a recorded step, or
plant a bug in the Clojure copy, such as running the transitions' actions in reverse order in
`execute-transition-content!` (`src/com/fulcrologic/statecharts/algorithms/v20150901_impl.cljc`
in the work directory). That bug changes the steps of about a quarter of 1,000 plain charts.

## Where the engines are known to differ

An ended session: all three report no active states (W3C Appendix D, exitInterpreter). Before
December 2026 the ports kept the top-level final state; see statecharts-py
`docs/open-questions.md`.
