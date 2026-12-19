(ns fulcro-spec.core (:require [clojure.string :as str]))
(def results (atom {:pass 0 :fail [] :error [] :specs 0}))
(def path (atom []))
(def => '=>) (def =fn=> '=fn=>) (def =throws=> '=throws=>) (def =check=> '=check=>)
(defn report! [ok? form actual expected]
  (if ok? (swap! results update :pass inc)
      (swap! results update :fail conj {:at @path :form form :actual actual :expected expected})))
(defn check-throws [f form expected]
  (let [e (try (f) ::none (catch :default e e))]
    (report! (and (not= ::none e)
               (cond (instance? js/RegExp expected) (boolean (re-find expected (str (.-message e))))
                     (map? expected) true (fn? expected) true (vector? expected) true :else true)) form (str e) (str expected))))
(defn triples [forms]
  ;; a string is a label unless an arrow follows it
  (loop [[a b & more :as fs] forms out []]
    (cond (empty? fs) out
      (and (string? a) (not (and (symbol? b) (re-find #"^=.*>$|^=>$" (name b))))) (recur (rest fs) out)
      :else (recur (rest more) (conj out a b (first more))))))
(defmacro assertions [& forms]
  (loop [fs (triples forms) out []]
    (if (empty? fs) `(do ~@out)
      (let [[a arrow e & more] fs
            c (case (if (symbol? arrow) (name arrow) (str arrow))
                "=>" `(let [a# ~a e# ~e] (report! (= a# e#) '~a a# e#))
                "=fn=>" `(let [a# ~a] (report! (boolean (~e a#)) '~a a# '~e))
                "=throws=>" `(check-throws (fn [] ~a) '~a ~e)
                `(report! false '~a :unsupported-arrow '~arrow))]
        (recur more (conj out c))))))
(defn in-path [label f]
  (swap! path conj label)
  (try (f) (catch :default e (swap! results update :error conj {:at @path :message (str (.-message e))}))
    (finally (swap! path pop))))
(defmacro behavior [label & body] `(in-path ~label (fn [] ~@body)))
(defmacro component [label & body] `(in-path ~label (fn [] ~@body)))
(defmacro specification [& body]
  (let [label (or (first (filter string? body)) "?") body (drop-while #(or (string? %) (keyword? %) (map? %)) body)]
    `(do (swap! results update :specs inc) (in-path ~label (fn [] ~@body)))))
(def queue (atom []))
(defn queue-async! [title checks] (swap! results update :specs inc) (swap! queue conj [title checks]))

(defmacro when-mocking [& forms]
  (loop [fs forms b []]
    (if (and (seq? (first fs)) (symbol? (second fs)) (= "=>" (name (second fs))))
      (recur (drop 3 fs) (conj b (ffirst fs) (list 'fn ['& '_] (nth fs 2))))
      `(with-redefs [~@b] ~@fs))))
