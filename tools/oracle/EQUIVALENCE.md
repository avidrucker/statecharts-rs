# What "the engines agree" means

The cross-checks (`crosscheck.sh`, and the workflows `cross-check engines` and `exhaustive cross-check`)
compare statecharts-py, this crate and the Clojure library (fulcrologic/statecharts, or the fork). Tony's
library is the reference: where they differ, the ports are wrong unless a decision says otherwise (see
statecharts-py `docs/open-questions.md`).

## What is compared

A **case** is a chart and a sequence of external events. Each engine starts the chart, then takes the events
one at a time. After the start and after each event (a **step**), it reports:

| Field | What it is |
|---|---|
| `states` | The active states, sorted by name. |
| `trace` | What ran during the step, in order: `+s` when `s` is entered, `-s` when it is exited, `s.tK` when transition K of `s` runs its content, `s.initial` for an `<initial>` transition, `h.default` for a history default. Every chart writes these with `<assign>` to the variable `T`. |
| `running` | Whether the session has not ended. |

Two engines **agree on a case** when every step is equal in all three fields. Statecharts-py records the
steps; this crate (`tests/differential.rs`) and the Clojure engine (`diff.cljs`) must reproduce them, and the
Clojure async engine must reproduce its sync engine (`diff_async.cljs`).

With `--send`, an input may also be a **time step** (`+100`: every engine's clock moves 100 ms). Each harness
holds the queued events of its engine: after the start and after each input, it delivers every due event one
at a time, earliest due first (ties in the order sent), then records the step. A step that delivers more than
100 events counts as a difference. The Clojure harnesses use Tony's manual queue, with `util/now-ms` read from
the harness clock; this crate's harness keeps the queue itself, from the `Send`, `Cancel` and `EndSession`
effects of `Machine::step`; statecharts-py's uses `MemoryEventQueue` with a `ManualClock`. On an `EndSession`
effect, this crate's harness drops what `MemoryQueue::end_session` drops: events for that session, and that
session's own delayed sends (an invoked child that is cancelled), and nothing else, so a child's `done.invoke`
for the parent stays queued.

So the comparison covers: which transitions are enabled and chosen (including conflicts, document order and
priority), exit and entry sets and their order, the order of all executable content, history, final states
and the end of a session, eventless transitions, and internal events.

## What is not compared

- **Data values.** Only the trace and the guards see the data. On the Clojure side the charts read and write
  plain atoms, not Tony's data model, so data model semantics (`<data>`, binding, `<assign>` to locations)
  are not checked here; IRP tests and each repo's own tests cover them.
- **Expressions.** The ports evaluate ECMAScript; the Clojure side gets functions translated from a fixed set
  of expressions (`cljs/oracle/chart.cljs`). Agreement holds for that set only.
- **Elements the charts never contain:** `<send>` to other targets or with other delays than 100 ms, more
  than one delayed `<send>` per chart, `<invoke>` other than one inline child per chart (see `--invoke`), `<script>`,
  `<log>`, `donedata`, error events (`error.execution`, `error.communication`), late binding.
- **What only one implementation has:** persistence (statecharts-py, this crate, statecharts-sql), the
  Fulcro integration, event loops.

## The two classes of charts

**Random** (`tools/generate_differential.py COUNT SEED`): nested and parallel states, finals, shallow and deep
history, explicit `<initial>`, eventless and internal transitions, transitions to several states, guards
(`In()`, data), `<raise>`, `done.state` events; with `--order-sensitive`, writes that do not commute and
guards that read them. Each run samples COUNT charts; it shows only that those charts agree.

**Exhaustive** (`tools/enumerate_differential.py STATES EVENTS TRANSITIONS LENGTH`): every chart in a class
defined by the bounds, each exactly once (states are named in document order), and every event sequence of
length LENGTH. The class: trees of up to STATES states (state, parallel, final); default initial states; up to
TRANSITIONS transitions, each with any source that is not final, an event or none (eventless), no target or
any one target, external, or internal where that differs. With `--history`, each compound or parallel state
also has no `<history>`, a shallow one (default: any one child) or a deep one (default: any one descendant),
and transitions may target history states. With `--raise`, each transition's content also raises nothing, `r1`,
`r2`, or `r1` then `r2`, and transitions may be triggered by `r1` or `r2`. Those are guarded like eventless
ones (`N < 2`, adding 1 to N), so a chart cannot raise events forever. With `--raise-entry-exit`, each state's
`<onentry>` raises nothing, `r1` or `r2`, and so does its `<onexit>`, and transitions may be triggered by `r1` or
`r2` (guarded the same way). With `--guards`, each transition on an external event has no guard, `In('s')` for any
state, `X % 2 == 0` or `X % 2 == 1`, and each transition's content may also write `X = (X + 1) % 97`; X starts
at 3. (Transitions that are eventless or triggered by a raised event keep their counter guard: the oracle
translates one condition per transition.) With `--initial`, each compound `<state>` uses its default (first child),
an `initial` attribute naming any one descendant, or an `<initial>` element whose transition targets any one
descendant (and writes `s.initial` to the trace), and `<scxml>` uses its default or an `initial` attribute naming
any one state. With `--multi-target`, a transition may also target a pair of states in different regions of the
same `<parallel>` (neither containing the other), in either order. With `--done-state`, a transition may also be
triggered by `done.state.ID` for any compound or parallel state, or by the prefix `done.state`; those transitions
keep the counter guard, so re-entering a final state cannot loop. With `--send`, an unguarded transition may also
send `e1` to its own session, with `<send event="e1" id="d" delay="100ms"/>` (at most one per chart: Tony's
library uses a send's element id as its send id, and element ids are unique) or with no delay (that transition
gets the counter guard), or run `<cancel sendid="d"/>`; and inputs may also be `+100`. With `--invoke`, at
most one non-final state per chart has `<invoke id="c">` with inline content, one of two children: "done"
(`<final id="cf"/>`, which ends at once, so the parent gets `done.invoke.c`) or "ping" (a state whose on-entry
sends `e1` to `#_parent` after 100 ms); transitions may also be triggered by `done.invoke.c` or `done.invoke`,
and inputs may also be `+100`. Tony's `<invoke>` takes a registered chart as `:src`, not inline content, so the
oracle registers each child under a key and the harnesses register those children next to the chart. A run that passes
proves, for that class:

> For every chart in the class and every sequence of LENGTH events, the engines agree on every step.

Every gap below, and every element under "What is not compared", has its own issue; the list and the order to
work them are in issue #29. It does not yet include guards that combine conditions or that test anything other
than `In()`, the parity of X and the counter,
or transitions to more than two states. Those are only sampled by the random class. Adding one
to the enumerator multiplies the class's size.

Sizes, and time on one 2-core machine (Tony's async engine is the slowest part, about 86 cases a second):

| Bounds (states, events, transitions, length) | Charts | Cases | Time, one machine |
|---|---|---|---|
| 2 2 2 3 | 751 | 6,008 | about 2 min |
| 3 2 2 3 (workflow default) | 9,996 | 79,968 | about 22 min; about 3 min a shard with 8 shards |
| 3 2 3 3 | 210,768 | 1,686,144 | about 8 h |
| 2 2 2 3 `--history` | 2,181 | 17,448 | about 7 min |
| 3 1 2 2 `--history` | 33,708 | 33,708 | about 16 min |
| 3 2 2 3 `--history` | 74,755 | 598,040 | about 2 h; 18 to 38 min a shard with 8 shards in CI |

| 2 1 2 2 `--raise` | 20,004 | 20,004 | about 6 min |
| 1 1 3 1 `--raise` | 33,825 | 33,825 | about 9 min |
| 2 2 2 3 `--raise` | 31,164 | 249,312 | about 50 min |
| 3 2 2 3 `--raise` | 427,975 | 3,423,800 | about 11 h |

| 1 1 3 1 `--raise-entry-exit` | 5,265 | 5,265 | about 1.5 min |
| 2 1 2 2 `--raise-entry-exit` | 100,692 | 100,692 | about 30 min (estimate); 137 to 254 s a shard with 8 shards in CI |
| 1 1 3 1 `--raise --raise-entry-exit` | 304,425 | 304,425 | about 1 h (estimate); 417 to 643 s a shard with 8 shards in CI |

| 2 1 2 3 `--guards` | 11,128 | 11,128 | about 3 min |
| 3 1 2 2 `--guards` | 206,075 | 206,075 | about 1 h (estimate); 222 to 458 s a shard with 8 shards in CI |
| 2 2 2 3 `--guards` | 37,020 | 296,160 | about 1.5 h (estimate); 266 to 556 s a shard with 8 shards in CI |

| 3 1 1 2 `--initial` | 4,329 | 4,329 | about 1.5 min |
| 3 2 1 2 `--initial` | 6,407 | 25,628 | about 8 min (estimate); 54 to 83 s a shard with 8 shards in CI |
| 3 1 2 2 `--initial` | 78,221 | 78,221 | about 25 min (estimate); 167 to 235 s a shard with 8 shards in CI |

| 3 1 2 2 `--multi-target` | 5,343 | 5,343 | about 2 min |
| 5 1 1 1 `--multi-target` | 14,761 | 14,761 | about 4.5 min |
| 3 2 2 3 `--multi-target` | 11,784 | 94,272 | about 25 min (estimate); 175 to 294 s a shard with 8 shards in CI |
| 5 1 2 1 `--multi-target` | 747,977 | 747,977 | about 3.5 h (estimate); 1,649 to 3,226 s a shard with 8 shards in CI, with nbb's heap raised to 12 GB |

| 2 2 2 3 `--done-state` | 1,648 | 13,184 | 263 s (done events never fire: see below) |
| 3 1 2 2 `--done-state` | 17,170 | 17,170 | 371 s |
| 3 2 2 3 `--done-state` | 26,681 | 213,448 | 325 to 500 s a shard with 8 shards in CI |
| 5 1 2 1 `--done-state` | 2,465,878 | 2,465,878 | shard 0/64 (38,530 cases): 922 s; the whole class not run yet (issue #46) |

| 2 1 2 3 `--send` | 4,768 | 38,144 | 651 s |
| 2 2 2 3 `--send` | 10,615 | 286,605 | 305 to 622 s a shard with 8 shards in CI |
| 3 1 2 2 `--send` | 64,899 | 259,596 | 405 to 639 s a shard with 8 shards in CI |
| 3 2 2 3 `--send` | 154,743 (before the one-delayed-send limit) | about 4 million | not run: too large |

| 2 1 2 2 `--invoke` | 6,080 | 24,320 | one machine, about 10 minutes (measured from the start and end of the run, not timed precisely) |
| 2 2 2 3 `--invoke` | 9,391 | 253,557 | 360 to 628 s a shard with 8 shards in CI |
| 3 1 2 1 `--invoke` | 111,113 | 222,226 | 266 to 494 s a shard with 8 shards in CI |
| 3 1 2 2 `--invoke` | 111,113 | 444,452 | not run (predicted about 18 minutes a shard from the 3 1 2 2 `--send` run, over the 15-minute budget) |

**Smallest bounds that test history.** Deep and shallow history differ only when the history's parent has a
grandchild, so at least 3 states. History changes anything only when the active states are not the defaults at
the time it records, so at least 2 transitions (one to move away from the defaults, one to leave and re-enter).
With 2 states, Rust with deep history treated as shallow still agrees on all 17,448 cases, so a 2-state run
proves nothing about deep history.

**Smallest bounds that test transitions to several states.** If an engine entered only the first target, the
second target's region would still be entered, through its default state. So the bug shows only when the
second target is not its region's default: a region with at least two states, at least 5 states in all (for
example a parallel over `s2` and `s3`, where `s3` holds `s4` and `s5`, and the target is `s2 s5`). With 3
states, "only the first target entered" agrees on all 5,343 cases of 3 1 2 2 `--multi-target`, in every
engine; with 5 (5 1 1 1), 246 cases differ.

**Smallest bounds that test done events.** A `done.state` event is raised only when a final state is entered,
and a final state cannot be a state's first child, so a compound state that can finish needs at least 3 states.
With 2 states, no done-triggered transition fires in any of the 13,184 cases of 2 2 2 3 `--done-state`; with 3,
72 of the 17,170 cases of 3 1 2 2 fire one (36 by `done.state.ID`, 36 by the prefix). A parallel's done event
raised when its first region finishes, instead of its last, shows only with a region that finishes and one that
does not: at least 5 states and 2 transitions (5 1 2 1). The full class, 2,465,878 cases, is not run yet: Avi
deferred it as too expensive for now (issue #21); shard 0/64 is checked below.

**Smallest bounds that test sends.** A delayed send that is delivered too early shows with one transition
that sends, then a step: 2 1 2 3 `--send` shows it in 5,903 of 38,144 cases. A cancel that does not stop the
event needs a send, a cancel that runs after it, and a time step: at least 2 transitions and 3 inputs (702 cases
of the same 38,144). A difference that only Tony's queue can make is untested if it is never reached: it puts an
event sent with no delay 1 ms before "now", where the ports put it at "now", which matters only when it is due
at the same moment as a delayed event; no case in the runs below differs.

**Smallest bounds that test invoke.** A child that is not cancelled when its state is exited shows only when
the state is exited while the child is still running and the child then sends: the "ping" child, one
transition that leaves or re-enters the invoking state, and a time step. 2 1 2 2 `--invoke` has these (a
self-transition on `s1`, then `+100`): the planted bug shows in 376 of 24,320 cases in Tony's engines.

**Smallest bounds that test the order of raised events.** Two raised events are handled in the order they were
raised only if both have a transition, and something raised them both: at least 3 transitions. With 2
transitions, handling them newest first still agrees on all 20,004 cases of 2 1 2 2 `--raise`; with 3
(1 1 3 1 `--raise`), 1,152 cases differ.

## Results

| Date | Bounds | Cases | Commits | Result |
|---|---|---|---|---|
| 2026-12-23 | 2 2 2 3 | 6,008 | statecharts-py `main`, this crate `main`, fork d6d7dc6 (one machine) | all agree |
| 2026-12-23 | 3 2 2 3 | 79,968 | statecharts-py 35b667d, this crate (PR #15), fork `main` (CI run 51400509078, 8 shards, 149 to 223 s each) | all agree |
| 2026-12-25 | 2 2 2 3 `--history` | 17,448 | statecharts-py `main`, this crate (#16 branch), fork 37207e5 (one machine) | all agree |
| 2026-12-25 | 3 1 2 2 `--history` | 33,708 | statecharts-py `main`, this crate (#16 branch), fork 37207e5 (one machine) | all agree |
| 2026-12-25 | 2 1 2 2 `--raise` | 20,004 | statecharts-py `main`, this crate (#17 branch), fork 37207e5 (one machine) | all agree |
| 2026-12-25 | 1 1 3 1 `--raise` | 33,825 | statecharts-py `main`, this crate (#17 branch), fork 37207e5 (one machine) | all agree |
| 2026-12-25 | 2 2 2 3 `--raise` | 249,312 | statecharts-py 72b56e1, this crate b9a48d2, fork 37207e5 (CI run 51712605385, 8 shards, 260 to 586 s each) | all agree |
| 2026-12-25 | 1 1 3 1 `--raise-entry-exit` | 5,265 | statecharts-py `main`, this crate (#34 branch), fork 37207e5 (one machine) | all agree |
| 2026-12-25 | 2 1 2 2 `--raise-entry-exit` | 100,692 | statecharts-py f116f6d, this crate 1bb0f9d, fork 1bd1f10 (CI run 51741138063, 8 shards) | all agree |
| 2026-12-25 | 1 1 3 1 `--raise --raise-entry-exit` | 304,425 | statecharts-py f116f6d, this crate 1bb0f9d, fork 1bd1f10 (CI run 51741147039, 8 shards) | all agree |
| 2026-12-25 | 2 1 2 3 `--guards` | 11,128 | statecharts-py `main`, this crate (#18 branch), fork 37207e5 (one machine) | all agree |
| 2026-12-25 | 2 2 2 3 `--guards` | 296,160 | statecharts-py f116f6d, this crate a879515, fork 1bd1f10 (CI run 51744321780, 8 shards) | all agree |
| 2026-12-25 | 3 1 2 2 `--guards` | 206,075 | statecharts-py f116f6d, this crate a879515, fork 1bd1f10 (CI run 51744331972, 8 shards) | all agree |
| 2026-12-25 | 3 1 1 2 `--initial` | 4,329 | statecharts-py `main`, this crate (#19 branch), fork `main` (one machine) | all agree |
| 2026-12-25 | 3 1 2 2 `--initial` | 78,221 | statecharts-py bed0ce7, this crate e65f1d7, fork 3958ac6 (CI run 51808330651, 8 shards) | all agree |
| 2026-12-25 | 3 2 1 2 `--initial` | 25,628 | statecharts-py bed0ce7, this crate e65f1d7, fork 3958ac6 (CI run 51808339116, 8 shards) | all agree |
| 2026-12-27 | 2 1 2 3 `--send` | 38,144 | statecharts-py bed0ce7, this crate (issue 22 branch), fork 3958ac6 (one machine) | all agree |
| 2026-12-27 | 2 2 2 3 `--send` | 286,605 | statecharts-py `main`, this crate 2a15a93, fork `main` (CI run 52152479294, 8 shards) | all agree |
| 2026-12-27 | 3 1 2 2 `--send` | 259,596 | statecharts-py `main`, this crate 2a15a93, fork `main` (CI run 52152491472, 8 shards) | all agree |
| 2027-01-01 | 2 1 2 2 `--invoke` | 24,320 | statecharts-py `main`, this crate (issue 23 branch), fork 3958ac6 (one machine) | all agree |
| 2027-01-01 | 2 2 2 3 `--invoke` | 253,557 | statecharts-py `main`, this crate dbc2248, fork `main` (CI run 53182963976, 8 shards) | all agree |
| 2027-01-01 | 3 1 2 1 `--invoke` | 222,226 | statecharts-py `main`, this crate dbc2248, fork `main` (CI run 53182982686, 8 shards) | all agree |
| 2026-12-27 | 2 2 2 3 `--done-state` | 13,184 | statecharts-py bed0ce7, this crate (issue 21 branch), fork 3958ac6 (one machine) | all agree (no done event fires) |
| 2026-12-27 | 3 1 2 2 `--done-state` | 17,170 | statecharts-py bed0ce7, this crate (issue 21 branch), fork 3958ac6 (one machine) | all agree |
| 2026-12-27 | 5 1 2 1 `--done-state`, shard 0/64 | 38,530 | statecharts-py bed0ce7, this crate (issue 21 branch), fork 3958ac6 (one machine) | all agree |
| 2026-12-27 | 3 2 2 3 `--done-state` | 213,448 | statecharts-py `main`, this crate a10885d, fork 65c2f1d (CI run 52123659713, 8 shards) | all agree |
| 2026-12-26 | 3 1 2 2 `--multi-target` | 5,343 | statecharts-py `main`, this crate (issue 20 branch), fork `main` (one machine) | all agree |
| 2026-12-26 | 5 1 1 1 `--multi-target` | 14,761 | statecharts-py `main`, this crate (issue 20 branch), fork `main` (one machine) | all agree |
| 2026-12-26 | 3 2 2 3 `--multi-target` | 94,272 | statecharts-py bed0ce7, this crate 6d528d5, fork 3958ac6 (CI run 51874817725, 8 shards) | all agree |
| 2026-12-26 | 5 1 2 1 `--multi-target` | 747,977 | statecharts-py bed0ce7, this crate 2e0261e, fork 3958ac6 (CI run 51875515393, 8 shards; the first run, 51874810310, ran out of nbb's 4 GB heap) | all agree |
| 2026-12-25 | 3 2 2 3 `--history` | 598,040 | statecharts-py 72b56e1, this crate b443510, fork 37207e5 (CI run 51701260279, 8 shards, 1,089 to 2,266 s each) | all agree |

## Checking that the comparison can fail

With the same 6,008 cases, each planted bug was reported:

| Planted bug | Cases that differ |
|---|---|
| Clojure sync: internal transitions treated as external (`(= :internal (:type t))` → `false`) | 554 |
| Clojure sync: states exited in reverse order (`reverse` around `in-exit-order` in `exit-states!`) | 1,524 |
| Clojure async only: internal treated as external | 554 in each async flavor |
| Rust: internal treated as external (`if false && e.t.internal ...`, `src/machine.rs`) | 554 |

History, with the 33,708 cases of bounds 3 1 2 2 `--history`:

| Planted bug | Cases that differ |
|---|---|
| Clojure sync: deep history recorded as shallow (`(if (= :deep type)` → `(if false` in `exit-states!`) | 46 |
| Clojure sync: history never recorded (the `assoc-in [::sc/history-value id]` removed) | 4,880 |
| Clojure async only: deep recorded as shallow | 46 in each async flavor |
| Rust: deep recorded as shallow (`let deep = false;`, `src/machine.rs`) | 46 |

Raised events:

| Planted bug | 2 1 2 2 `--raise` (20,004) | 1 1 3 1 `--raise` (33,825) |
|---|---|---|
| Clojure sync: raised events handled newest first (`:raise` puts the event at the front of the queue) | 0 | 1,152 |
| Clojure sync: raised events dropped (`:raise` does nothing) | 1,792 | 5,504 |
| Clojure async only: handled newest first | 0 | 1,152 in each async flavor |
| Rust: handled newest first (`push_front` in `Action::Raise`) | 0 | 1,152 |
| Rust: raised events dropped | 1,792 | 5,504 |

Raised on entry and exit, with the 5,265 cases of 1 1 3 1 `--raise-entry-exit` (one state; a self-transition
exits and re-enters it, so its on-exit and on-entry both raise, and two more transitions handle `r1` and `r2`):

| Planted bug | Cases that differ |
|---|---|
| Clojure sync: events raised in on-entry put ahead of those already queued (`enter-states!`) | 128 |
| Clojure async only: the same | 128 in each async flavor |
| Rust: the same (`rotate_left` after `run_blocks(&node.on_entry)`, `src/machine.rs`) | 128 |

Guards, with the 11,128 cases of 2 1 2 3 `--guards`:

| Planted bug | Cases that differ |
|---|---|
| Clojure sync: guards on event transitions ignored (`condition-match` → `true` in `select-transitions!`) | 3,443 |
| Clojure sync: a false guard blocks later transitions (only the first transition matching the event is considered, then dropped if its guard fails) | 1,464 |
| Clojure async only: guards ignored | 3,443 in each async flavor |
| Rust: guards ignored (`select`, `src/machine.rs`) | 3,443 |
| Rust: a false guard blocks later transitions | 1,464 |

Without `--guards`, the blocking bug in Rust still agrees on all 6,008 cases of 2 2 2 3: only guards show it.

Initial states, with the 4,329 cases of 3 1 1 2 `--initial`:

| Planted bug | Cases that differ |
|---|---|
| Clojure `chart.cljc` (shared by sync and async): the `initial` attribute ignored, on `<scxml>` and `<state>` | 1,508 (sync vs async: 0, as both use it) |
| Clojure sync: the `<initial>` transition's content never run (`enter-states!`) | 1,178 |
| Clojure async only: the same | 1,178 in each async flavor |
| Rust: the `initial` attribute ignored on `<state>` only (`src/scxml.rs`) | 188 |
| Rust: the `<initial>` transition's content never run (`src/machine.rs`) | 1,178 |

The oracle itself had this bug: `cljs/oracle/chart.cljs` dropped the `initial` attribute. With the old
`chart.cljs` (main before #38), 1,508 of the 4,329 cases differ, and every one of them has an `initial`
attribute; the 2,821 without one agree. With the fix, none differ. Smallest: `<scxml initial="s2">` over
`<state id="s1"/>` and `<final id="s2"/>`: the ports start in s2 and end; the old oracle started in s1.

Transitions to several states, with the 14,761 cases of 5 1 1 1 `--multi-target` (on 3 1 2 2, 0 differ; see
above):

| Planted bug | Cases that differ |
|---|---|
| Clojure sync: only the first target entered (`compute-entry-set!`: the first of the targets and of the effective targets) | 246 |
| Clojure async only: the same | 246 in each async flavor |
| Rust: the same (`enter_states`, `src/machine.rs`) | 246 |

Done events, with shard 0/64 of 5 1 2 1 `--done-state` (38,530 cases; 0 differ unplanted):

| Planted bug | Cases that differ |
|---|---|
| Clojure sync: a parallel's done event raised when any region finishes (`every?` to `some`, `enter-states!`) | 16 |
| Clojure async only: the same | 16 in each async flavor |
| Rust: the same (`in_final_state`, `children.all` to `children.any`, `src/machine.rs`) | 16 |

The async check compares the async engine with the sync one, so a bug planted in both shows no difference there:
plant it in the async engine alone.

Sends, with the 38,144 cases of 2 1 2 3 `--send` (0 differ unplanted):

| Planted bug | Cases that differ |
|---|---|
| Clojure sync: delays ignored (`:delay 0` in the `:send` content) | 5,903 |
| Clojure async only: the same | 5,903 in each async flavor |
| Rust: the same (`send`, `src/machine.rs`: delay 0) | 5,903 |
| Clojure sync: a cancelled event still delivered (the `:cancel` content does nothing) | 702 |
| Clojure async only: the same | 702 in each async flavor |
| Rust: the same (no `Cancel` effect) | 702 |

Invoke, with the 24,320 cases of 2 1 2 2 `--invoke` (0 differ unplanted):

| Planted bug | Cases that differ |
|---|---|
| Clojure sync: a child not cancelled when its state is exited (`cancel-active-invocations!` removed from `exit-states!`) | 376 |
| Clojure async only: the same | 376 in each async flavor |
| Rust: the same (`cancel_invocations` removed from the exit loop of a microstep, `src/machine.rs`) | 2,401 |

Rust's count differs from Tony's. Why is not known yet; both show that the planted bug is caught.

When planting a bug in Rust by hand, restore the file so that its timestamp is newer than the planted build
(write it, or `touch` it). Restored with its old timestamp, cargo keeps the planted build: on 2026-12-25 that made
the unchanged code appear to differ on 5,504 cases.
