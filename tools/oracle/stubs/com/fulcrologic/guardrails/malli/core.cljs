(ns com.fulcrologic.guardrails.malli.core)
(def => :ret) (def | :such-that) (def ? :maybe)
(defn- strip [body]
  ;; drop the [args => ret] gspec that follows the arg vector
  (letfn [(one [[args & more]] (if (and (vector? (first more)) (next more)) (cons args (next more)) (cons args more)))]
    (if (vector? (first body)) (one body) (map one body))))
(defmacro >defn [nm & body]
  (let [[doc body] (if (string? (first body)) [(first body) (next body)] [nil body])
        [m body] (if (map? (first body)) [(first body) (next body)] [nil body])]
    `(defn ~nm ~@(strip body))))
(defmacro >defn- [nm & body] `(>defn ~nm ~@body))
(defmacro >def [& _] nil)
(defmacro >fdef [& _] nil)
