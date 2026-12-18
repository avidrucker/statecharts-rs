#!/usr/bin/env bash
# Mutation testing: plant one small bug at a time and check that a test fails.
#
# Repeatable: cargo-mutants makes the same bugs from the same code, and this runs them in a
# fixed order (--no-shuffle). The tests read fixed fixtures, not random input.
#
#   tools/mutants.sh                        # every bug, compared with the baseline
#   tools/mutants.sh -f src/ecma.rs         # one file (any cargo-mutants option works)
#   tools/mutants.sh --shard 1/4            # a quarter of them; the same quarter every time
#   tools/mutants.sh --update-baseline      # a full run that accepts the current survivors
#
# A bug "survives" when every test still passes with it. tools/mutants-baseline.txt lists
# the survivors of the last full run, named without line numbers so that edits elsewhere
# don't change them. The run prints new survivors and ones now caught, and exits with 3 if
# there are new ones (other failures exit with other codes). The Postgres tests need a server (DATABASE_URL); without one this
# refuses to start, since bugs in the Postgres store would all seem to survive.
#
# Needs cargo-mutants 27.1.0: cargo install cargo-mutants --version 27.1.0 --locked
set -euo pipefail
cd "$(dirname "$0")/.."
VERSION=27.1.0
BASELINE=tools/mutants-baseline.txt
OUT=target/mutants.out

update=0
args=()
for a in "$@"; do
  if [ "$a" = --update-baseline ]; then update=1; else args+=("$a"); fi
done
if [ $update = 1 ] && [ ${#args[@]} -gt 0 ]; then
  echo "The baseline is only updated by a full run, without other options." >&2; exit 2
fi
have=$(cargo mutants --version 2>/dev/null | awk '{print $2}') || true
if [ "$have" != "$VERSION" ]; then
  echo "Needs cargo-mutants $VERSION (found: ${have:-none}):" >&2
  echo "  cargo install cargo-mutants --version $VERSION --locked" >&2
  exit 2
fi
export REQUIRE_POSTGRES=1
# Some bugs make a test allocate without end. With this cap such a test fails, so the bug counts
# as caught, instead of the machine running out of memory. MUTANTS_MEMORY_KB=unlimited turns it off.
ulimit -v "${MUTANTS_MEMORY_KB:-4194304}"

mkdir -p target
status=0
cargo mutants --no-shuffle -o target ${args[@]+"${args[@]}"} || status=$?
# 0: all caught; 2: some survived; 3: some timed out (they count as caught). Others: failure.
case $status in 0|2|3) ;; *) echo "cargo mutants failed ($status)" >&2; exit $status ;; esac

# Names without line numbers: "src/x.rs:12:5: replace a with b" -> "src/x.rs #1: replace a with b",
# where #1 counts identical changes in that file over the whole list, so it doesn't depend on
# which part was run or which bugs were caught.
cargo mutants --list 2>/dev/null | awk '{raw=$0; sub(/:[0-9]+:[0-9]+: /, " "); k=$0; n[k]++;
  f=$1; $1=""; print raw "\t" f " #" n[k] ":" $0}' > "$OUT/names.tsv"
name() { awk -F'\t' 'NR==FNR {m[$1]=$2; next} {print (($0 in m) ? m[$0] : $0)}' "$OUT/names.tsv" - | sort; }
name < "$OUT/missed.txt" > "$OUT/survivors.txt"
caught=$(cat "$OUT/caught.txt" "$OUT/timeout.txt" 2>/dev/null | wc -l)
missed=$(wc -l < "$OUT/survivors.txt")
echo
echo "$caught of $((caught + missed)) bugs caught"

if [ $update = 1 ]; then
  { echo "# Bugs that no test catches, from: tools/mutants.sh --update-baseline"; cat "$OUT/survivors.txt"; } > "$BASELINE"
  echo "Wrote $missed survivors to $BASELINE"; exit 0
fi
[ -f "$BASELINE" ] || : > "$BASELINE"
grep -v '^#' "$BASELINE" | sort > "$OUT/baseline.txt" || true
# Only bugs that this run tried can be "now caught".
cat "$OUT/caught.txt" "$OUT/timeout.txt" 2>/dev/null | name > "$OUT/caught-names.txt" || true
new=$(comm -23 "$OUT/survivors.txt" "$OUT/baseline.txt")
fixed=$(comm -12 "$OUT/baseline.txt" "$OUT/caught-names.txt")
[ -n "$fixed" ] && { echo; echo "Now caught:"; echo "$fixed" | sed 's/^/  /'; }
if [ -n "$new" ]; then echo; echo "New survivors:"; echo "$new" | sed 's/^/  /'; exit 3; fi
