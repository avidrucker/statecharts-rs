#!/usr/bin/env bash
# Compare all three engines on random charts, or on every chart in a bounded class.
#
# Usage: tools/oracle/crosscheck.sh PATH_TO_STATECHARTS_PY PATH_TO_CLOJURE_CHECKOUT COUNT SEED [--order-sensitive]
#        tools/oracle/crosscheck.sh - PATH_TO_CLOJURE_CHECKOUT --cases CASES.json
#        tools/oracle/crosscheck.sh PATH_TO_STATECHARTS_PY PATH_TO_CLOJURE_CHECKOUT --exhaustive STATES EVENTS TRANSITIONS LENGTH [I/N] [--history] [--raise] [--raise-entry-exit] [--guards] [--initial] [--multi-target] [--done-state] [--send] [--invoke]
#
# 1. statecharts-py makes COUNT random charts (or every chart in the class, see
#    tools/enumerate_differential.py; I/N runs shard I of N; --history adds history states) and records how
#    it runs them.
# 2. This crate replays them (tests/differential.rs).
# 3. The Clojure engine replays them, sync, and compares its async engine with its sync one.
# Exits non-zero if any engine differs. Same COUNT and SEED, same charts.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
crate=$(cd "$here/../.." && pwd)
py=$1; [ "$py" = - ] || py=$(cd "$1" && pwd); clj=$(cd "$2" && pwd); shift 2

work=${WORK:-$(mktemp -d)}
mkdir -p "$work"
echo "work directory: $work"
python=${PYTHON:-python3}
if [ "$1" = --cases ]; then
  # Cases recorded earlier (expected steps included), such as tools/oracle/regressions/cases.json.
  cp "$2" "$work/cases.json"
  count=999999999
elif [ "$1" = --exhaustive ]; then
  bounds=("$2" "$3" "$4" "$5"); shift 5; flags=()
  for a in "$@"; do
    case "$a" in
      */*) flags+=(--shard "$a") ;;
      --history) bounds+=(--history) ;;
      --raise) bounds+=(--raise) ;;
      --raise-entry-exit) bounds+=(--raise-entry-exit) ;;
      --guards) bounds+=(--guards) ;;
      --initial) bounds+=(--initial) ;;
      --multi-target) bounds+=(--multi-target) ;;
      --done-state) bounds+=(--done-state) ;;
      --send) bounds+=(--send) ;;
      --invoke) bounds+=(--invoke) ;;
      *) echo "unknown argument: $a" >&2; exit 2 ;;
    esac
  done
  "$python" "$crate/tools/enumerate_differential.py" "$py" "${bounds[@]}" --count
  "$python" "$crate/tools/enumerate_differential.py" "$py" "${bounds[@]}" "${flags[@]}" > "$work/cases.json"
  count=999999999
else
  count=$1; seed=$2; shift 2
  "$python" "$crate/tools/generate_differential.py" "$py" "$count" "$seed" "$@" > "$work/cases.json"
fi
"$python" "$here/conv.py" "$work/cases.json" "$work/trees.json" "$count"

status=0
echo "== Rust"
DIFFERENTIAL_CASES="$work/cases.json" cargo test --quiet --manifest-path "$crate/Cargo.toml" \
  --test differential same_behavior_as_the_python_port || status=1

[ -d "$here/node_modules/nbb" ] || (cd "$here" && pnpm install --frozen-lockfile --silent)
(cd "$work" && "$python" "$here/setup.py" "$clj")
# nbb holds all of trees.json in memory; a shard of 5-state charts outgrew node's default 4 GB heap (CI run
# 51874810310). NODE_HEAP_MB sets the limit; GitHub's ubuntu-latest runners have 16 GB.
export NODE_OPTIONS="--import $here/h.mjs --max-old-space-size=${NODE_HEAP_MB:-12288}"
cp="$work/src:$here/stubs:$here/cljs"
echo "== Clojure, sync"
(cd "$work" && "$here/node_modules/.bin/nbb" --classpath "$cp" "$here/diff.cljs" trees.json diffs.json) || status=1
echo "== Clojure, async against sync"
(cd "$work" && "$here/node_modules/.bin/nbb" --classpath "$cp" "$here/diff_async.cljs" trees.json) || status=1
exit $status
