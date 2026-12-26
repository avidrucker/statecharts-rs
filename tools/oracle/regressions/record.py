#!/usr/bin/env python3
"""Record the regression cases: fixed charts for bugs found in this harness or the engines.

Usage: tools/oracle/regressions/record.py PATH_TO_STATECHARTS_PY > tools/oracle/regressions/cases.json

Each case names the bug it guards. statecharts-py records the expected steps, in the same form as
tools/generate_differential.py; `crosscheck.sh - CLOJURE --cases tools/oracle/regressions/cases.json` replays
them in this crate and in the Clojure library (sync, and async against sync). CI runs that on every PR.
"""

import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(sys.argv[1]) / "src"))
from statecharts import initialize, make_chart, make_env, process_event  # noqa: E402
from statecharts.ecma import EcmaExecutionModel  # noqa: E402
from statecharts.scxml import load_string  # noqa: E402


def trace(text):
    return f"<assign location=\"T\" expr=\"T + '{text};'\"/>"


def s(kind, sid, *children, initial=None):
    attr = f' initial="{initial}"' if initial else ""
    return (f'<{kind} id="{sid}"{attr}><onentry>{trace("+" + sid)}</onentry><onexit>{trace("-" + sid)}</onexit>'
            + "".join(children) + f"</{kind}>")


def scxml(*children, initial=None):
    attr = f' initial="{initial}"' if initial else ""
    return (f'<scxml xmlns="http://www.w3.org/2005/07/scxml" version="1.0" datamodel="ecmascript"{attr}>'
            "<datamodel><data id=\"T\" expr=\"''\"/><data id=\"N\" expr=\"0\"/></datamodel>"
            + "".join(children) + "</scxml>")


# The oracle dropped the initial attribute on <scxml> and <state> (statecharts-rs PR 38, WWG-6).
INITIAL = "oracle dropped the initial attribute (PR 38)"
CASES = [
    (INITIAL, scxml(s("state", "s1"), s("final", "s2"), initial="s2")),
    (INITIAL, scxml(s("state", "s1", s("state", "s2"), s("state", "s3")), initial="s3")),
    (INITIAL, scxml(s("state", "s1", s("state", "s2"), s("state", "s3"), initial="s3"))),
    (INITIAL, scxml(s("state", "s1", s("state", "s2"), s("state", "s3", s("state", "s4")), initial="s4"))),
]


def main():
    out = []
    for guards, xml in CASES:
        env = make_env(make_chart(load_string(xml)[0]), execution_model=EcmaExecutionModel())
        wm, seen, steps = initialize(env), 0, []
        for event in [None, "e1"]:
            if event:
                wm = process_event(env, wm, event)
            t = wm.datamodel["T"]
            steps.append({"states": sorted(wm.configuration), "trace": t[seen:], "running": wm.running})
            seen = len(t)
        out.append({"guards": guards, "xml": xml, "events": ["e1"], "steps": steps})
    json.dump(out, sys.stdout, indent=1)


main()
