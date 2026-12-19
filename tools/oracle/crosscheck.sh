#!/usr/bin/env bash
# Compare all three engines on random charts.
#
# Usage: tools/oracle/crosscheck.sh PATH_TO_STATECHARTS_PY PATH_TO_CLOJURE_CHECKOUT COUNT SEED [--order-sensitive]
#
# 1. statecharts-py makes COUNT random charts and records how it runs them.
# 2. This crate replays them (tests/differential.rs).
# 3. The Clojure engine replays them, sync, and compares its async engine with its sync one.
# Exits non-zero if any engine differs. Same COUNT and SEED, same charts.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
crate=$(cd "$here/../.." && pwd)
py=$(cd "$1" && pwd); clj=$(cd "$2" && pwd); count=$3; seed=$4; shift 4

work=${WORK:-$(mktemp -d)}
mkdir -p "$work"
echo "work directory: $work"
python=${PYTHON:-python3}
"$python" "$crate/tools/generate_differential.py" "$py" "$count" "$seed" "$@" > "$work/cases.json"
"$python" "$here/conv.py" "$work/cases.json" "$work/trees.json" "$count"

status=0
echo "== Rust"
DIFFERENTIAL_CASES="$work/cases.json" cargo test --quiet --manifest-path "$crate/Cargo.toml" \
  --test differential same_behavior_as_the_python_port || status=1

[ -d "$here/node_modules/nbb" ] || (cd "$here" && pnpm install --frozen-lockfile --silent)
(cd "$work" && "$python" "$here/setup.py" "$clj")
export NODE_OPTIONS="--import $here/h.mjs"
cp="$work/src:$here/stubs:$here/cljs"
echo "== Clojure, sync"
(cd "$work" && "$here/node_modules/.bin/nbb" --classpath "$cp" "$here/diff.cljs" trees.json diffs.json) || status=1
echo "== Clojure, async against sync"
(cd "$work" && "$here/node_modules/.bin/nbb" --classpath "$cp" "$here/diff_async.cljs" trees.json) || status=1
exit $status
