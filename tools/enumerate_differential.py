#!/usr/bin/env python3
"""Enumerate every chart in a bounded class and record how statecharts-py runs it.

Usage: enumerate_differential.py PATH_TO_STATECHARTS_PY STATES EVENTS TRANSITIONS LENGTH [--history] [--raise] [--raise-entry-exit] [--guards] [--initial] [--multi-target] [--done-state] [--send] [--invoke] [--shard I/N] [--count] > cases.json

The class, for the given bounds:

- Structure: every ordered tree of 1 to STATES states under <scxml>. Each state is a <state> (atomic or
  compound), a <parallel> (2 or more children, none of them final) or a <final> (a leaf, never the first child
  of <scxml> or of a compound state, which would be entered at once). The default initial state is used.
- Transitions: every list of 0 to TRANSITIONS transitions. Each has a source (any state that is not final); a
  trigger, one of the events e1..eEVENTS, or none (eventless, guarded by cond="N < 2" and adding 1 to N, so
  eventless loops stop); a target, none (targetless) or any one state; and a type, external, or internal when
  every target is a proper descendant of the source (otherwise the two types behave the same). Transitions of
  one source keep their order, which sets their priority; sources follow document order.
- History (with --history): each compound or parallel state has no <history>, a shallow one whose default
  transition targets any one of its children, or a deep one whose default targets any one of its descendants.
  History states are named h1, h2, ... in document order of their parents, and are also possible transition
  targets. A history's default transition writes `h.default` to the trace.
- Raised events (with --raise): each transition's content also raises nothing, r1, r2, or r1 then r2, and a
  transition may be triggered by r1 or r2. Those transitions are guarded like eventless ones (cond="N < 2",
  adding 1 to N), so a transition that raises the event that triggers it cannot loop forever.
- Raised on entry and exit (with --raise-entry-exit): each state's <onentry> raises nothing, r1 or r2 after its
  trace, and so does its <onexit>; transitions may be triggered by r1 or r2, guarded as above.
- Guards (with --guards): each transition triggered by e1..eEVENTS has no guard, In('s') for any state s, or
  X % 2 == 0 or X % 2 == 1; and each transition's content may also write X = (X + 1) % 97 (which flips its
  parity). X starts at 3. Transitions triggered otherwise keep their counter guard (the oracle translates one
  condition per transition).
- Initial states (with --initial): each compound <state> uses its default (its first child), an initial
  attribute naming any one of its descendants, or an <initial> element whose transition targets any one of its
  descendants and writes `s.initial` to the trace; and <scxml> uses its default or an initial attribute naming
  any one state.
- Several targets (with --multi-target): a transition may also target a pair of states that lie in different
  regions of the same <parallel> (neither containing the other), written in either order ("a b" and "b a"),
  since entry follows document order, not the order of the target list.
- Done events (with --done-state): a transition may also be triggered by done.state.ID for any compound or
  parallel state ID of the chart, or by the prefix done.state, which matches all of them. Those transitions are
  guarded like eventless ones (cond="N < 2", adding 1 to N), so re-entering a final state cannot loop forever.
- Sends (with --send): transition content may also be a delayed <send event="e1" id="d" delay="100ms"/> (at most
  one per chart, since Tony's library uses a send's element id as its send id and ids must be unique), an
  immediate <send event="e1"/>, or <cancel sendid="d"/> (only on unguarded transitions). An immediate send gets
  the counter guard (cond="N < 2", adding 1 to N), so a transition cannot keep sending the event that triggers it.
  Input sequences may also hold the time step "+100", which advances every engine's clock by 100 ms. After the
  start and after each input, every queued event that is due is delivered, one at a time, earliest due first
  (ties in the order sent), before the step is recorded.
- Invocations (with --invoke): at most one non-final state per chart holds <invoke id="c"> with an inline child
  chart, one of two: "done" (only a <final>, so it ends at once and its parent gets done.invoke.c) or "ping" (on
  entry it sends e1 to #_parent with a 100 ms delay, then stays). A transition may also be triggered by
  done.invoke.c or the prefix done.invoke, with the counter guard of done events. Inputs then include the
  time step "+100", with the delivery rule of --send.
- Inputs: every sequence of exactly LENGTH events from e1..eEVENTS. Shorter sequences are prefixes of these.

States are named s1, s2, ... in document order, so each chart in the class appears exactly once.

Each case records the same steps as generate_differential.py: after the start and after each event, the
sorted active states, the new part of the trace T (entries, exits and transition actions, in order), and
whether the session is still running. tests/differential.rs and tools/oracle/diff.cljs replay them.

With --shard I/N (I from 0 to N-1), only the charts whose number in the enumeration leaves remainder I when
divided by N; the N shards together are the whole class. With --count, prints how many charts and cases the bounds
give (all shards), and records nothing.
"""

import itertools
import json
import sys
from functools import lru_cache
from pathlib import Path

repo = sys.argv[1]
max_states, n_events, max_transitions, length = (int(a) for a in sys.argv[2:6])
EVENTS = [f"e{i}" for i in range(1, n_events + 1)]
shard, shards = 0, 1
with_history = "--history" in sys.argv
with_raise = "--raise" in sys.argv
with_entry_exit = "--raise-entry-exit" in sys.argv
RAISED = ["r1", "r2"] if with_raise or with_entry_exit else []
with_guards = "--guards" in sys.argv
with_initial = "--initial" in sys.argv
with_multi = "--multi-target" in sys.argv
with_done = "--done-state" in sys.argv
with_send = "--send" in sys.argv
with_invoke = "--invoke" in sys.argv
CHILD = 'xmlns="http://www.w3.org/2005/07/scxml" version="1.0" datamodel="ecmascript"'
INVOKE_CHILDREN = {
    "done": f'<scxml {CHILD}><final id="cf"/></scxml>',
    "ping": f'<scxml {CHILD}><state id="cw"><onentry><send event="e1" target="#_parent" delay="100ms"/></onentry></state></scxml>',
}
SENDS = [None, "delayed", "immediate", "cancel"] if with_send else [None]
TIME_STEP = "+100"
WRITES = [None, "(X + 1) % 97"] if with_guards else [None]
ENTRY_EXIT = [(a, b) for a in (None, "r1", "r2") for b in (None, "r1", "r2")] if with_entry_exit else [(None, None)]
RAISES = [(), ("r1",), ("r2",), ("r1", "r2")] if with_raise else [()]
if "--shard" in sys.argv:
    shard, shards = (int(x) for x in sys.argv[sys.argv.index("--shard") + 1].split("/"))
    assert 0 <= shard < shards, "--shard I/N needs 0 <= I < N"


def forests(n):
    """Every list of sibling subtrees with exactly n states in total."""
    if n == 0:
        yield []
        return
    for k in range(1, n + 1):
        for first in trees(k):
            for rest in forests(n - k):
                yield [first, *rest]


def trees(n):
    if n == 1:
        yield ("final", [])
    for kind in ("state", "parallel"):
        for kids in forests(n - 1):
            if kids and kids[0][0] == "final":
                continue
            if kind == "parallel" and (len(kids) < 2 or any(c[0] == "final" for c in kids)):
                continue
            yield (kind, kids)


def structures():
    for n in range(1, max_states + 1):
        for kids in forests(n):
            if kids[0][0] != "final":
                yield kids


def numbered(kids):
    """[(id, kind, path, node)] in document order."""
    out = []

    def walk(node, path):
        out.append((f"s{len(out) + 1}", node[0], path, node))
        for i, c in enumerate(node[1]):
            walk(c, path + (i,))

    for i, k in enumerate(kids):
        walk(k, (i,))
    return out


def histories(states):
    """Every assignment of no history, or one history with its default target, to each compound or parallel state.

    Yields lists of (history id, parent index, "shallow" or "deep", default target index); without --history,
    only the empty list."""
    eligible = [i for i, (_, kind, _, node) in enumerate(states) if node[1]] if with_history else []

    def below(i, deep):
        path = states[i][2]
        return [j for j, (_, _, p, _) in enumerate(states)
                if len(p) > len(path) and p[: len(path)] == path and (deep or len(p) == len(path) + 1)]

    choices = [[None] + [("shallow", d) for d in below(i, False)] + [("deep", d) for d in below(i, True)]
               for i in eligible]
    for picked in itertools.product(*choices):
        out = []
        for i, choice in zip(eligible, picked):
            if choice is not None:
                out.append((f"h{len(out) + 1}", i, choice[0], choice[1]))
        yield out


def targets(states, hist):
    """Every possible transition target: (id, path). A history state counts as a child of its parent."""
    return [(sid, path) for sid, _, path, _ in states] + [(hid, states[p][2] + (-1,)) for hid, p, _, _ in hist]


def target_pairs(states):
    """Pairs of state indices in different regions of the same <parallel>, in both orders."""
    pairs = []
    for a, (_, _, pa, _) in enumerate(states):
        for b, (_, _, pb, _) in enumerate(states):
            if a == b:
                continue
            k = 0
            while k < min(len(pa), len(pb)) and pa[k] == pb[k]:
                k += 1
            if k == len(pa) or k == len(pb):
                continue  # one contains the other
            parent = next((i for i, (_, _, p, _) in enumerate(states) if p == pa[:k]), None)
            if parent is not None and states[parent][1] == "parallel":
                pairs.append((a, b))
    return pairs


def done_triggers(states):
    """done.state.ID for every compound or parallel state, and the prefix done.state (with --done-state)."""
    if not with_done:
        return []
    return [f"done.state.{sid}" for sid, kind, _, node in states if kind == "parallel" or (kind == "state" and node[1])] + ["done.state"]


def invoke_triggers():
    """done.invoke.c and the prefix done.invoke (with --invoke)."""
    return ["done.invoke.c", "done.invoke"] if with_invoke else []


def counted(trigger):
    """Triggers that get the counter guard: eventless, raised events, and done events."""
    return trigger is None or trigger in RAISED or trigger.startswith(("done.state", "done.invoke"))


def options(states, hist):
    tgts = targets(states, hist)
    target_sets = [None, *[(i,) for i in range(len(tgts))], *(target_pairs(states) if with_multi else [])]
    opts = []
    for si, (_, kind, sp, _) in enumerate(states):
        if kind == "final":
            continue
        for trigger in [*EVENTS, None, *RAISED, *done_triggers(states), *invoke_triggers()]:
            for ti in target_sets:
                types = ["external"]
                paths = [tgts[i][1] for i in ti] if ti is not None else []
                if paths and all(len(tp) > len(sp) and tp[: len(sp)] == sp for tp in paths):
                    types.append("internal")
                guards = [None] if counted(trigger) or not with_guards else (
                    [None, *[f"In('{sid}')" for sid, _, _, _ in states], "X % 2 == 0", "X % 2 == 1"])
                for typ in types:
                    for raises in RAISES:
                        for guard in guards:
                            for write in WRITES:
                                for send in (SENDS if guard is None else [None]):
                                    opts.append((si, trigger, ti, typ, raises, guard, write, send))
    return opts


def transition_lists(opts):
    """Every list of 0..max_transitions options, sorted by source (stable within a source)."""
    for t in range(max_transitions + 1):
        for combo in itertools.product(opts, repeat=t):
            # At most one delayed send per chart: Tony's library uses a send's element id as its send id.
            if all(combo[i][0] <= combo[i + 1][0] for i in range(t - 1)) and sum(o[-1] == "delayed" for o in combo) <= 1:
                yield combo


def count_lists(opts):
    """How many lists transition_lists yields: per source, a options without a delayed send and d with one."""
    sizes = {}
    for o in opts:
        a, d = sizes.get(o[0], (0, 0))
        sizes[o[0]] = (a, d + 1) if o[-1] == "delayed" else (a + 1, d)
    sizes = list(sizes.values())

    @lru_cache(None)
    def ways(i, left, delayed_left):
        if i == len(sizes):
            return 1 if left == 0 else 0
        a, d = sizes[i]
        total = 0
        for k in range(left + 1):
            total += a ** k * ways(i + 1, left - k, delayed_left)
            if delayed_left and k:
                total += k * d * a ** (k - 1) * ways(i + 1, left - k, 0)
        return total

    return sum(ways(0, t, 1) for t in range(max_transitions + 1))


def trace(text):
    return f"<assign location=\"T\" expr=\"T + '{text};'\"/>"


def initial_choices(states):
    """Every choice of how <scxml> and each compound <state> pick their initial states.

    Yields (root choice, {state index: choice}); a choice is None (the default), ("attr", target index) or
    ("element", target index)."""
    if not with_initial:
        yield None, {}
        return
    compounds = [i for i, (_, kind, _, node) in enumerate(states) if kind == "state" and node[1]]

    def below(i):
        path = states[i][2]
        return [j for j, (_, _, p, _) in enumerate(states) if len(p) > len(path) and p[: len(path)] == path]

    root = [None, *[("attr", j) for j in range(len(states))]]
    per = [[None, *[("attr", d) for d in below(i)], *[("element", d) for d in below(i)]] for i in compounds]
    for r in root:
        for picked in itertools.product(*per):
            yield r, dict(zip(compounds, picked))


def invoke_choices(states):
    """None, or (state index, child) for every non-final state and each child in INVOKE_CHILDREN (with --invoke)."""
    yield None
    if with_invoke:
        for i, (_, kind, _, _) in enumerate(states):
            if kind != "final":
                for child in INVOKE_CHILDREN:
                    yield i, child


def entry_exit_choices(states):
    """Every choice of (raised on entry, raised on exit) for each state."""
    return itertools.product(ENTRY_EXIT, repeat=len(states))


def render(states, hist, transitions, raises_on=None, initial=(None, {}), invoke=None):
    root_initial, initials = initial
    tgts = targets(states, hist)
    history_of = {p: (hid, typ, d) for hid, p, typ, d in hist}
    by_source = {}
    for tr in transitions:
        by_source.setdefault(tr[0], []).append(tr)
    index = {id(node): i for i, (_, _, _, node) in enumerate(states)}

    def element(node):
        i = index[id(node)]
        sid, kind = states[i][0], states[i][1]
        on_entry, on_exit = raises_on[i] if raises_on else (None, None)
        body = [f"<onentry>{trace('+' + sid)}{f'<raise event=\"{on_entry}\"/>' if on_entry else ''}</onentry>",
                f"<onexit>{trace('-' + sid)}{f'<raise event=\"{on_exit}\"/>' if on_exit else ''}</onexit>"]
        choice = initials.get(i)
        if choice and choice[0] == "element":
            body.append(f'<initial><transition target="{states[choice[1]][0]}">'
                        f"{trace(sid + '.initial')}</transition></initial>")
        if i in history_of:
            hid, typ, d = history_of[i]
            body.append(f'<history id="{hid}" type="{typ}"><transition target="{states[d][0]}">'
                        f"{trace(hid + '.default')}</transition></history>")
        if invoke and invoke[0] == i:
            body.append(f'<invoke id="c"><content>{INVOKE_CHILDREN[invoke[1]]}</content></invoke>')
        body += [element(c) for c in node[1]]
        for k, (_, trigger, ti, typ, raises, guard, write, send) in enumerate(by_source.get(i, [])):
            attrs, content = [], [trace(f"{sid}.t{k}")]
            if write:
                content.append(f'<assign location="X" expr="{write}"/>')
            content += [f'<raise event="{r}"/>' for r in raises]
            if send == "delayed":
                content.append('<send event="e1" id="d" delay="100ms"/>')
            elif send == "immediate":
                content.append('<send event="e1"/>')
            elif send == "cancel":
                content.append('<cancel sendid="d"/>')
            if send == "immediate" and trigger is not None and not counted(trigger):
                attrs.append('cond="N &lt; 2"')
                content.append('<assign location="N" expr="N + 1"/>')
            if guard:
                attrs.append(f'cond="{guard}"')
            if trigger is not None and counted(trigger):
                attrs.append(f'event="{trigger}" cond="N &lt; 2"')
                content.append('<assign location="N" expr="N + 1"/>')
            elif trigger is None:
                attrs.append('cond="N &lt; 2"')
                content.append('<assign location="N" expr="N + 1"/>')
            else:
                attrs.append(f'event="{trigger}"')
            if ti is not None:
                attrs.append(f'target="{" ".join(tgts[i][0] for i in ti)}"')
            if typ == "internal":
                attrs.append('type="internal"')
            body.append(f"<transition {' '.join(attrs)}>{''.join(content)}</transition>")
        attr = f' initial="{states[choice[1]][0]}"' if choice and choice[0] == "attr" else ""
        return f'<{kind} id="{sid}"{attr}>{"".join(body)}</{kind}>'

    roots = [node for (_, _, path, node) in states if len(path) == 1]
    return (
        '<scxml xmlns="http://www.w3.org/2005/07/scxml" version="1.0" datamodel="ecmascript"'
        + (f' initial="{states[root_initial[1]][0]}"' if root_initial else "")
        + '>'
        '<datamodel><data id="T" expr="\'\'"/><data id="N" expr="0"/>'
        + ('<data id="X" expr="3"/>' if with_guards else "")
        + "</datamodel>"
        + "".join(element(r) for r in roots)
        + "</scxml>"
    )


def charts():
    for kids in structures():
        states = numbered(kids)
        for hist in histories(states):
            for initial in initial_choices(states):
                for raises_on in entry_exit_choices(states):
                    for invoke in invoke_choices(states):
                        for transitions in transition_lists(options(states, hist)):
                            yield render(states, hist, transitions, raises_on, initial, invoke)


def main():
    sequences = [list(s) for s in itertools.product([*EVENTS, *([TIME_STEP] if with_send or with_invoke else [])], repeat=length)]
    if "--count" in sys.argv:
        n = sum(count_lists(options(states, hist)) * len(ENTRY_EXIT) ** len(states)
                * sum(1 for _ in initial_choices(states)) * sum(1 for _ in invoke_choices(states))
                for states in map(numbered, structures()) for hist in histories(states))
        print(f"{n} charts, {n * len(sequences)} cases ({len(sequences)} event sequences each)")
        return
    sys.path.insert(0, str(Path(repo) / "src"))
    from statecharts import ManualClock, MemoryEventQueue, initialize, make_chart, make_env, process_event
    from statecharts.ecma import EcmaExecutionModel
    from statecharts.scxml import load_string

    def snapshot(wm, skip):
        t = wm.datamodel["T"]
        return {"states": sorted(wm.configuration), "trace": t[skip:], "running": wm.running}, len(t)

    out = sys.stdout
    out.write("[")
    first = True
    for number, xml in enumerate(charts()):
        if number % shards != shard:
            continue
        chart = make_chart(load_string(xml)[0])
        for events in sequences:
            clock = ManualClock(0.0)
            queue = MemoryEventQueue(clock=clock)
            env = make_env(chart, execution_model=EcmaExecutionModel(), event_queue=queue)

            def deliver_due(wm):
                """Deliver every due queued event, one at a time, earliest due first (ties in the order sent)."""
                for _ in range(100):
                    due = [e for e in queue._pending if e[0] <= clock.now()]
                    if not due or not wm.running:
                        return wm
                    first_due = min(due, key=lambda e: (e[0], e[1]))
                    queue._pending.remove(first_due)
                    wm = process_event(env, wm, first_due[2])
                raise RuntimeError("more than 100 queued events in one step")

            wm = deliver_due(initialize(env))
            step, seen = snapshot(wm, 0)
            steps = [step]
            for e in events:
                if e == TIME_STEP:
                    clock.advance(0.1)
                else:
                    wm = process_event(env, wm, e)
                wm = deliver_due(wm)
                step, seen = snapshot(wm, seen)
                steps.append(step)
            out.write(("" if first else ",") + json.dumps({"xml": xml, "events": events, "steps": steps},
                                                          separators=(",", ":")))
            first = False
    out.write("]")


main()
