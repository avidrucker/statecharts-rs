# What went wrong

Mistakes made while working on this repo, oldest first. Each entry says what happened, what it caused, how
it was caught, how it was fixed, and what prevents it. A mistake gets its entry on the day it is found
(tracked in avidrucker/cross-repo-experiments#8).

To add one, copy the template at the end and give it the next number.

## WWG-1: Two planted history bugs were never planted (2026-12-25)

- **What happened:** the prove-arm script for history (#16) passed each bug as `name:file:old:new` and split
  it with `IFS=:`. The Clojure code it replaced contains colons (`::sc/history-value`, `:deep`), so the split
  cut the strings short. The replacement step failed its own check, and the script went on to the comparison
  anyway.
- **Effect:** two lines read "33708 charts, 0 differ" for "deep treated as shallow" and "history never
  recorded" in Tony's sync engine. They were really reruns of the unchanged code. If taken at face value,
  they would have meant the check could not see two real history bugs.
- **How it was caught:** the script's own assertion printed a traceback just above each result.
- **Fix:** the arms were rerun with the strings passed whole. They gave 46 and 4,880 differing cases
  (`tools/oracle/EQUIVALENCE.md`, History).
- **Prevention:** rule 1 below.

## WWG-2: A stale build made unchanged Rust code look wrong (2026-12-25)

- **What happened:** the prove-arm script for `<raise>` (#17, PR #31) planted a bug in `src/machine.rs`,
  then restored the file with `shutil.move` from a backup. The backup kept its older timestamp, so cargo
  judged the last build, the one with the planted bug, to be up to date.
- **Effect:** the next control run reported "5504 differ" between Rust and Python with no bug planted. That
  looked like a real Rust bug in raised events.
- **How it was caught:** the same chart was in a smaller class where all engines had agreed. A rebuild after
  `touch src/machine.rs` then agreed on all 33,825 and all 20,004 cases.
- **Fix:** the script writes restored files fresh, so their timestamp is new. `EQUIVALENCE.md` says how to
  restore a planted Rust file.
- **Prevention:** rule 2 below.

## WWG-3: The 2-state history claim was stated before it was measured (2026-12-25)

- **What happened:** I wrote that a 2-state class cannot tell deep history from shallow, from reasoning alone.
- **Effect:** none in the end, because it was right. But the claim went out before any evidence for it.
- **How it was caught:** I noticed it while writing up #16.
- **Fix:** I measured it: with deep history treated as shallow, Rust still agrees on all 17,448 cases of
  2 2 2 3 `--history`. That result is in `EQUIVALENCE.md`.
- **Prevention:** rule 3 below.

## WWG-4: The time per shard was underestimated (2026-12-25)

- **What happened:** I estimated about 15 minutes per shard for 3 2 2 3 `--history` (598,040 cases), and gave
  it as a fact.
- **Effect:** the run took 1,089 to 2,266 s per shard (18 to 38 minutes). That was still inside the 120-minute
  job limit, so nothing failed.
- **How it was caught:** CI run 51701260279.
- **Fix:** `EQUIVALENCE.md` gives the measured times.
- **Prevention:** rule 3 below.

## WWG-5: A commit went out without the doc changes it claimed (2026-12-25)

- **What happened:** for #18 (PR #36), a Python script edited `tools/oracle/EQUIVALENCE.md` by replacing
  anchor sentences. One anchor was stale (the sentence had changed in #35), so the script stopped on its
  assertion before writing the file. The shell command went on to `git add`, `git commit`, `git push` and
  opening the PR, because the edit and the commit were not chained so that the failure stopped them.
- **Effect:** the first commit of PR #36 and its description said `EQUIVALENCE.md` described `--guards`, its
  sizes and prove arms, but the file was unchanged. The CI runs were not affected, because they do not read it.
- **How it was caught:** the traceback in the output, just above the PR link.
- **Fix:** the doc changes were applied with the right anchor in the next commit (34a0d8e).
- **Prevention:** rule 4 below.

## WWG-6: A bridge bug was fixed without first showing it fail (2026-12-25)

- **What happened:** while adding `--initial` (#19, PR #38), I found that `tools/oracle/cljs/oracle/chart.cljs`
  dropped the `initial` attribute on `<state>` and `<scxml>`. I fixed it and showed only the green side (all
  4,329 cases agree), not that the old code failed on the same cases.
- **Effect:** the fix was right, but nothing showed it was needed or that it was the whole fix, until Avi asked.
- **How it was caught:** Avi asked whether the bug had been reproduced before the fix.
- **Fix:** the red arm was run on the same 4,329 cases with the old `chart.cljs`: 1,508 differ, all of them
  with an `initial` attribute; with the fix, 0. Recorded in `tools/oracle/EQUIVALENCE.md`.
- **Prevention:** rule 5 below.

## WWG-7: The same commit-without-its-doc mistake, despite rule 4 (2026-12-26)

- **What happened:** for issue 20 (PR 39), the `EQUIVALENCE.md` edit stopped on a stale anchor, as in WWG-5. The
  command started with `cd /tmp/rsq && set -e && python3 - <<EOF`. bash does not apply `set -e` to a command in an
  `&&` list, so the failure did not stop the `git commit`, `git push` and PR that followed.
- **Effect:** PR 39's first commit, and its description, went out without the `EQUIVALENCE.md` changes. The CI
  runs were not affected, because they do not read it.
- **How it was caught:** the traceback above the PR link, the same way as WWG-5.
- **Fix:** the edit was rerun as `python3 ... || exit 1`, then committed (1504042).
- **Prevention:** rule 6 below. Rule 4 says what should happen but not how, and the way it was followed did not
  work.

## Rules these entries suggest

1. **A prove arm counts only if its bug is in the code that ran.** Check that the replacement happened (the
   diff is not empty), and stop the script if it did not. A prove arm that reports no difference is
   suspect until that check passes. (WWG-1)
2. **After restoring a planted file, rebuild, and rerun the control arm** before trusting the next result.
   Restore by writing the file, or `touch` it, never by moving a backup back. (WWG-2)
3. **Measure before stating, or label it.** A claim about behavior, or an estimate of time or size, is either
   measured first or labelled as an estimate or a hypothesis until it is. (WWG-3, WWG-4)
4. **A step that fails stops the steps that depend on it.** Run edits, commits and pushes with `set -e`, or
   join them with `&&`, and check `git diff --stat` before committing. (WWG-5)
5. **A bug fix counts only with its red arm.** Before or alongside the fix, run the old code on the same inputs
   and record that it fails, and on which inputs; then show the fix passes them. This holds for harness and
   tooling bugs as much as engine bugs. (WWG-6)
6. **Make each dependent step check the one before it explicitly:** `step || exit 1`, or `set -e` on its own line
   before the steps, never inside an `&&` list, where bash ignores it. Then read the output for a traceback
   before trusting the commit. (WWG-7)

## Template

```
## WWG-N: <what went wrong, in a few words> (<date>)

- **What happened:**
- **Effect:**
- **How it was caught:**
- **Fix:**
- **Prevention:** <a rule above, a new rule, or why none is needed>
```
