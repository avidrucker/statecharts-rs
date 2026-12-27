# Claude's ideas

Ideas that Claude, the AI assistant, has proposed while working on this repo. Each one names the entries in
`docs/what-went-wrong.md` it came from.

**None of these is a rule.** Claude wrote them without Avi's approval, so nobody follows them as rules,
Claude included. An idea becomes a rule only when Avi approves it; it then moves into the project's rules and
its entry here says where. Avi's decisions are tracked in avidrucker/cross-repo-experiments#8.

To add one, give it the next number and the what-went-wrong entries behind it. Don't reword an existing idea:
if one turns out wrong or ineffective, add a new one and say so to Avi.

## Ideas (proposed, none approved)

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
   before trusting the commit. (WWG-7; idea 4's method did not work)
7. **Keep a `final_state` field naming the top-level `<final>` that ended a session**, so callers can still tell how
   it ended once the configuration is empty. Claude added it on 2026-12-18 without Avi's approval. Tony's engine has
   no such field, and the goal is to match Tony's spec, so it is being removed (#51).
