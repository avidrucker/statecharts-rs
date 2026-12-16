#!/usr/bin/env python3
"""Generate random charts and record how statecharts-py runs them.

Usage: generate_differential.py PATH_TO_STATECHARTS_PY COUNT SEED [--order-sensitive] > cases.json

Each chart logs every entry, exit and transition into the variable T, so a case
pins the order of actions as well as the resulting states. The output is read by
tests/differential.rs.

With --order-sensitive, transitions also raise events and make writes to X that do not
commute, and guards read X. The order of actions can then decide which states are reached.
"""
import json
import random
import sys
from pathlib import Path

repo, count, seed = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
order_sensitive = "--order-sensitive" in sys.argv[4:]
sys.path.insert(0, str(Path(repo) / "src"))

import statecharts.algorithm  # noqa: E402
from statecharts import initialize, make_chart, make_env, process_event  # noqa: E402
from statecharts.ecma import EcmaExecutionModel  # noqa: E402
from statecharts.scxml import load_string  # noqa: E402

# Give up early on charts that raise events in a cycle; they are skipped.
statecharts.algorithm.MAX_SETTLE_ITERATIONS = 300

EVENTS = ["e1", "e2", "e3", "e4"]
rnd = random.Random(seed)


class Node:
    def __init__(self, kind, nid, parent):
        self.kind, self.id, self.parent = kind, nid, parent
        self.children, self.histories = [], []

    def walk(self):
        yield self
        for c in self.children:
            yield from c.walk()

    def ancestors(self):
        n = self.parent
        while n:
            yield n
            n = n.parent


def grow(node, depth, counter):
    low = 2 if node.kind in ("scxml", "parallel") else 1
    for _ in range(rnd.randint(low, 3)):
        counter[0] += 1
        kinds = ["state"] * 5 + ["parallel"] * 3
        # A final state comes after another child, or it would be entered at once.
        if node.kind == "state" or (node.kind == "scxml" and node.children):
            kinds += ["final"]
        child = Node(rnd.choice(kinds), f"s{counter[0]}", node)
        node.children.append(child)
        if child.kind == "parallel" and depth <= 1:
            child.kind = "state"
        if child.kind == "parallel" or (child.kind == "state" and depth > 1 and rnd.random() < 0.6):
            grow(child, depth - 1, counter)
    if node.kind != "scxml" and rnd.random() < 0.35:
        counter[0] += 1
        node.histories.append((f"h{counter[0]}", rnd.choice(["shallow", "deep"])))


def trace(text):
    return f"<assign location=\"T\" expr=\"T + '{text};'\"/>"


def orthogonal(a, b):
    above_a = [a, *a.ancestors()]
    common = next((x for x in [b, *b.ancestors()] if x in above_a), None)
    return common is not None and common.kind == "parallel" and common not in (a, b)


WRITES = ["(X * 2) % 97", "(X + 1) % 97", "(X * 3 + 5) % 97"]


def transition(node, states, histories, index):
    """A random transition, with order-sensitive content if that was asked for."""
    attrs, body = plain_transition(node, states, histories, index)
    if order_sensitive:
        if rnd.random() < 0.5:
            body.append(f'<assign location="X" expr="{rnd.choice(WRITES)}"/>')
        if rnd.random() < 0.35:
            body.append(f'<raise event="r{rnd.randint(1, 2)}"/>')
        if rnd.random() < 0.25 and not any(a.startswith("cond") for a in attrs):
            attrs.append(f'cond="X % 2 == {rnd.randint(0, 1)}"')
        # Fewer targets mean fewer conflicts, so more transitions are taken together.
        if rnd.random() < 0.35:
            attrs = [a for a in attrs if not a.startswith("target")]
    return f"<transition {' '.join(attrs)}>{''.join(body)}</transition>"


def plain_transition(node, states, histories, index):
    attrs, body = [], [trace(f"{node.id}.t{index}")]
    eventless = rnd.random() < 0.12
    if eventless:
        # The counter stops eventless cycles.
        attrs.append(f'cond="N &lt; {rnd.randint(1, 6)}"')
        body.append('<assign location="N" expr="N + 1"/>')
    else:
        events = EVENTS + (["done.state", f"r{rnd.randint(1, 2)}"])
        attrs.append(f'event="{rnd.choice(events)}"')
        if rnd.random() < 0.2:
            attrs.append(f"cond=\"In('{rnd.choice(states).id}')\"")
        if rnd.random() < 0.15:
            body.append(f'<raise event="r{rnd.randint(1, 2)}"/>')
    if rnd.random() < 0.9:
        if histories and rnd.random() < 0.3:
            targets = [rnd.choice(histories)]
        else:
            first = rnd.choice(states)
            targets = [first.id]
            partners = [s for s in states if orthogonal(first, s)]
            if partners and rnd.random() < 0.4:
                targets.append(rnd.choice(partners).id)
        attrs.append(f'target="{" ".join(targets)}"')
        if rnd.random() < 0.3:
            attrs.append('type="internal"')
    return attrs, body


def render(node, states, histories):
    out = [f'<{node.kind} id="{node.id}">']
    below = [n for n in node.walk() if n is not node]
    if node.kind == "state" and node.children and rnd.random() < 0.5:
        out.append(
            f'<initial><transition target="{rnd.choice(below).id}">'
            f"{trace(node.id + '.initial')}</transition></initial>"
        )
    out.append(f"<onentry>{trace('+' + node.id)}</onentry>")
    out.append(f"<onexit>{trace('-' + node.id)}</onexit>")
    parts = [render(c, states, histories) for c in node.children]
    if node.kind != "final":
        # Transitions may be written before, between or after the child states.
        for i in range(rnd.choice([0, 1, 1, 2, 3])):
            at = 0 if rnd.random() < 0.6 else rnd.randint(0, len(parts))
            parts.insert(at, transition(node, states, histories, i))
    for hid, kind in node.histories:
        options = below if kind == "deep" else node.children
        out.append(
            f'<history id="{hid}" type="{kind}"><transition target="{rnd.choice(options).id}">'
            f"{trace(hid + '.default')}</transition></history>"
        )
    out.extend(parts)
    out.append(f"</{node.kind}>")
    return "".join(out)


def chart():
    root = Node("scxml", None, None)
    grow(root, rnd.randint(2, 4), [0])
    states = [n for n in root.walk() if n is not root]
    histories = [h for n in states for h, _ in n.histories]
    return (
        '<scxml xmlns="http://www.w3.org/2005/07/scxml" version="1.0" datamodel="ecmascript">'
        "<datamodel><data id=\"T\" expr=\"''\"/><data id=\"N\" expr=\"0\"/>"
        + ('<data id="X" expr="3"/>' if order_sensitive else "")
        + "</datamodel>"
        + "".join(render(c, states, histories) for c in root.children)
        + "</scxml>"
    )


def snapshot(wm, skip):
    trace = wm.datamodel["T"]
    states = sorted(wm.configuration)
    return {"states": states, "trace": trace[skip:], "running": wm.running}, len(trace)


def record(xml):
    env = make_env(make_chart(load_string(xml)[0]), execution_model=EcmaExecutionModel())
    wm = initialize(env)
    first, seen = snapshot(wm, 0)
    steps, events = [first], [rnd.choice(EVENTS) for _ in range(8)]
    for e in events:
        wm = process_event(env, wm, e)
        step, seen = snapshot(wm, seen)
        steps.append(step)
    return {"xml": xml, "events": events, "steps": steps}


def main():
    cases = []
    while len(cases) < count:
        try:
            case = record(chart())
        except RuntimeError:
            continue
        # A chart that never reacts proves nothing.
        if sum(bool(s["trace"]) for s in case["steps"][1:]) >= 2:
            cases.append(case)
    json.dump(cases, sys.stdout, separators=(",", ":"))


main()
