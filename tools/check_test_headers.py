#!/usr/bin/env python3
"""Check that every test has the header that TESTING.md defines.

Usage:
    python3 scripts/check_test_headers.py [PATH ...] [--matrix matrix.json]

PATH defaults to tests/ (and src/ for Rust). Python tests are top-level `test_*` functions in
test_*.py; Rust tests are functions marked #[test] or #[tokio::test] in .rs files. Exits 1 if any
header is missing a field, has the fields out of order, has an unknown Kind, or uses a word
that TESTING.md bans. With --matrix (from scripts/test_matrix.py), also lists the Python tests
that no planted bug makes fail; that list is a report, not a failure.

The same script is in statecharts-py and statecharts-rs; keep the two copies identical.
"""

import argparse
import ast
import json
import os
import re
import sys

FIELDS = ["Rule", "Given", "When", "Then", "Kind", "Catches"]
KINDS = {"standard", "project", "regression", "tooling"}
BANNED = [r"\bcorrectly\b", r"\bproperly\b", r"\bas expected\b", r"\bworks\b", r"\bhandles\b",
          r"\bappropriate(ly)?\b", r"\bshould\b", r"\betc\b", r"\bvarious\b"]
SOURCE = {"standard": r"\b(W3C|ECMA-262|RFC)\b",
          "project": r"(docs/|behavior-register|open-questions|README|guide|RULES|src/)",
          "regression": r"(#\d+|\b[0-9a-f]{7,40}\b)",
          "tooling": r"\S"}


def parse(header):
    """Fields start at the left margin; a line indented under a field continues it."""
    fields, order, problems, current = {}, [], [], None
    for raw in header.splitlines():
        if not raw.strip():
            continue
        m = re.match(r"^(\w+):\s*(.*)$", raw)
        if m and m.group(1) in FIELDS:
            current = m.group(1)
            if current in fields:
                problems.append(f"field {current} twice")
            fields[current] = m.group(2).strip()
            order.append(current)
        elif current and raw[0].isspace():
            fields[current] += " " + raw.strip()
        else:
            problems.append(f"line is neither a field nor indented under one: {raw.strip()[:40]!r}")
    return fields, order, problems


def check(name, header):
    if not header:
        return ["no header"]
    fields, order, problems = parse(header)
    missing = [f for f in FIELDS if f not in fields]
    if missing:
        problems.append("missing " + ", ".join(missing))
    elif order != FIELDS:
        problems.append("fields out of order: " + ", ".join(order))
    kind = fields.get("Kind", "").strip()
    if "Kind" in fields and kind not in KINDS:
        problems.append(f"unknown Kind {kind!r}")
    elif kind in SOURCE and not re.search(SOURCE[kind], fields.get("Rule", "")):
        problems.append(f"a {kind} Rule must cite its source (see TESTING.md, Kind)")
    if fields.get("Rule") and kind != "tooling" and not re.search(r"\b(MUST|SHOULD|MAY)\b", fields["Rule"]):
        problems.append("Rule has no BCP 14 keyword (MUST, MUST NOT, SHOULD, SHOULD NOT, MAY)")
    text = " ".join(fields.values())
    for b in BANNED:
        m = re.search(b, text, flags=0 if b == r"\bshould\b" else re.I)
        if m:
            problems.append(f"banned word {m.group(0)!r}")
    return problems


def python_tests(path):
    tree = ast.parse(open(path, encoding="utf-8").read())
    for node in tree.body:
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.name.startswith("test_"):
            yield node.name, ast.get_docstring(node) or ""


def _doc_above(lines, i):
    """The /// lines above line i, skipping attributes."""
    k = i - 1
    while k >= 0 and re.match(r"^\s*#\[", lines[k]):
        k -= 1
    doc = []
    while k >= 0 and re.match(r"^\s*///", lines[k]):
        doc.insert(0, re.sub(r"^\s*/// ?", "", lines[k]))
        k -= 1
    return "\n".join(doc)


def rust_tests(path):
    """#[test] functions, and the functions that an `on_each! { name ... }` block turns into
    a test per store (a #[test] inside a macro definition, with `$`, is not itself one)."""
    text = open(path, encoding="utf-8").read()
    lines = text.splitlines()
    for i, line in enumerate(lines):
        if not re.match(r"^\s*#\[(tokio::)?test\b", line) or "$" in line:
            continue
        j = i
        while j < len(lines) and not re.search(r"\bfn\s+\w+", lines[j]):
            j += 1
        name = re.search(r"\bfn\s+(\w+)", lines[j]).group(1) if j < len(lines) else "?"
        yield name, _doc_above(lines, i)
    for block in re.findall(r"\bon_each!\s*\{([^}]*)\}", text):
        for name in block.split():
            at = [i for i, l in enumerate(lines) if re.match(rf"^\s*(pub\s+)?fn\s+{name}\b", l)]
            yield name, _doc_above(lines, at[0]) if at else ""


def files(paths):
    for p in paths:
        if os.path.isfile(p):
            yield p
            continue
        for d, dirs, fs in os.walk(p):
            dirs[:] = sorted(x for x in dirs if x not in ("target", "node_modules", "__pycache__", "w3c"))
            for f in sorted(fs):
                if (f.startswith("test_") and f.endswith(".py")) or f.endswith(".rs"):
                    yield os.path.join(d, f)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("paths", nargs="*")
    ap.add_argument("--matrix")
    a = ap.parse_args()
    paths = a.paths or [p for p in ("tests", "src") if os.path.isdir(p)]
    bad, total, names = 0, 0, set()
    for f in files(paths):
        found = python_tests(f) if f.endswith(".py") else rust_tests(f)
        for name, header in found:
            total += 1
            names.add(f"{os.path.relpath(f)}::{name}")
            for p in check(name, header):
                bad += 1
                print(f"{f}::{name}: {p}")
    print(f"{total} tests, {bad} problems")
    if a.matrix:
        caught = {t for ts in json.load(open(a.matrix))["bugs"].values() for t in ts}
        idle = sorted(n for n in names if n.split("::")[0].endswith(".py") and n not in caught)
        for n in idle:
            print(f"no planted bug makes this fail: {n}")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
