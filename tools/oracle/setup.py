#!/usr/bin/env python3
"""Prepare fulcrologic/statecharts to run on nbb, without Maven.

Usage: setup.py PATH_TO_STATECHARTS_CHECKOUT   (then: pnpm install, in tools/oracle)

Copies the sources to src/ and the specs to test/, and applies the platform patches.
None of them touches engine logic: macros are exposed to the interpreter, clojure.spec
declarations are dropped, and the W3C test macro is rewritten for the stub test runner.
"""
import re, shutil, sys
from pathlib import Path

repo = Path(sys.argv[1])
for d in ("src", "test"):
    shutil.rmtree(d, ignore_errors=True)
shutil.copytree(repo / "src/main", "src")
shutil.copytree(repo / "src/test", "test")
L = "com/fulcrologic/statecharts"
for d in (f"src/{L}/integration", f"src/{L}/visualization", f"test/{L}/integration",
          f"test/{L}/visualization", f"test/{L}/data_model/integration",
          f"test/{L}/algorithms/v20150901_async"):
    shutil.rmtree(d)
for f in [Path(f"test/{L}/promise_spec.cljc"), *Path(f"test/{L}/event_queue").glob("core_async*")]:
    f.unlink()

def edit(path, f):
    p = Path(path); s = p.read_text(); p.write_text(f(s))

for p in Path("src").rglob("*.cljc"):
    edit(p, lambda s: re.sub(r"#\?\(:cljs \(:require-macros.*?\]\)\)", " ",
        re.sub(r"#\?\(:clj\s+\(defmacro", "#?(:cljs (defmacro", s), flags=re.S).replace("goog.DEBUG", "false"))
edit(f"src/{L}/promise.cljc", lambda s: s.replace("(:ns &env)", "true").replace(
    "#?(:cljs (defmacro let", "#?(:cljs (def promesa-available? false))\n#?(:cljs (defmacro let", 1))
def impl(s):
    s = re.sub(r"\n\(s/fdef in-state-context\n.*?\n\n", "\n\n", s, flags=re.S)
    s = s.replace("    [clojure.spec.alpha :as s]\n", "")
    return re.sub(r"#\?\(:clj\s+\(s/fdef with-processing-context.*?any\?\)\)\)\)", "", s, flags=re.S)
edit(f"src/{L}/algorithms/v20150901_impl.cljc", impl)
# The interpreter wraps an exception each time it crosses a promise. The engine recognizes an exception by
# identity, so undo exactly those wrappers (:type :sci/error) there.
def unwrap(s):
    s = s.replace("(defn- error-raised?", "(defn- unsci [e] (if (and (= :sci/error (:type (ex-data e))) (ex-cause e)) (recur (ex-cause e)) e))\n\n(defn- error-raised?", 1)
    s = s.replace("deref (contains? e))", "deref (contains? (unsci e)))")
    return s.replace("(some-> (::errors-raised env) (vswap! conj e))", "(some-> (::errors-raised env) (vswap! conj (unsci e)))")
for f in ("v20150901_impl", "v20150901_async_impl"):
    edit(f"src/{L}/algorithms/{f}.cljc", unwrap)
def runner(s):
    s = s[:s.index(";; Test macro")] + """
#?(:cljs (defmacro async-specification [title & forms]
  (let [triples (partition 3 (fulcro-spec.core/triples forms))]
    `(fulcro-spec.core/queue-async! ~title [~@(map (fn [[a arrow e]] [(list 'fn [] a) (list 'quote a) (list 'fn [] e)]) triples)]))))
"""
    return s.replace("#?(:cljs (:require-macros [com.fulcrologic.statecharts.irp.runner]))", "").replace("#?(:cljs [cljs.test])", "")
edit(f"test/{L}/irp/runner.cljc", runner)
