;; Runs each case on the sync engine, the async engine, and the async engine with every
;; expression returning a promise, and reports any case where the steps differ.
;; Usage: nbb --classpath src:stubs:cljs diff_async.cljs CASES.json
(ns diff-async
  (:require [com.fulcrologic.statecharts :as sc] [com.fulcrologic.statecharts.simple :as simple]
            [com.fulcrologic.statecharts.simple-async :as sa] [com.fulcrologic.statecharts.protocols :as sp]
            [promesa.core :as p] [oracle.chart :as oc] ["fs" :as fs]))

(def cases (js->clj (js/JSON.parse (fs/readFileSync (first *command-line-args*) "utf8"))))
(def out (atom []))

(defn- wrap [c how]
  (update c ::sc/elements-by-id
          (fn [m] (into {} (map (fn [[k el]] [k (reduce (fn [el s] (let [f (get el s)] (if (fn? f) (assoc el s (how f)) el)))
                                                         el [:expr :cond])]))
                        m))))

(defn- deliver-due [pr en wm n]
  (if (>= n 100)
    (p/rejected (js/Error. "more than 100 queued events in one step"))
    (if-let [qe (and (::sc/running? wm) (oc/take-due en))]
      (p/then (sp/process-event! pr en wm qe) (fn [wm] (deliver-due pr en wm (inc n))))
      wm)))

(defn- drive [mk reg how tree events]
  (oc/reset-data!)
  (let [en (mk) _ (reg en :c (wrap (oc/statechart tree) how))
        _ (doseq [[k c] @oc/children] (reg en k (wrap c how))) pr (::sc/processor en)]
    ;; A case that throws or loops is recorded as a difference, never left unhandled.
    (p/catch
     (reduce (fn [a ev]
              (p/then a (fn [[wm out]]
                          (if (and wm (not (::sc/running? wm)))
                            [wm out]
                            (p/then (p/then (p/then (p/resolved nil)
                                                    (fn [_] (cond (nil? ev) (sp/start! pr en :c {::sc/session-id :s})
                                                                  (= ev oc/time-step) (do (swap! oc/clock + 100) wm)
                                                                  :else (sp/process-event! pr en wm (keyword ev)))))
                                            ;; Deliver due queued events one at a time, awaiting each.
                                            (fn [wm] (deliver-due pr en wm 0)))
                                    (fn [wm] [wm (conj out (oc/observe wm))]))))))
            (p/resolved [nil []]) (cons nil events))
     (fn [e] [nil [{:error (str (.-message e))}]]))))

(def strict-async #(assoc (sa/simple-env) ::sc/errors-abort-siblings? true))
(def promised (fn [f] (fn [e d] (p/then (p/resolved nil) (fn [_] (f e d))))))

(p/let [_ (reduce (fn [a [i {:strs [tree events]}]]
                    (p/then a (fn [_]
                                (when (aget js/process.env "ORACLE_PROGRESS") (js/console.error "case" i))
                                (p/let [s (drive simple/strict-env simple/register! identity tree events)
                                        x (drive strict-async sa/register! identity tree events)
                                        d (drive strict-async sa/register! promised tree events)]
                                  (when (not= (second s) (second x)) (swap! out conj {:case i :kind "async"}))
                                  (when (not= (second s) (second d))
                                    (swap! out conj {:case i :kind "async with promises"
                                                     :first (first (remove (fn [[a b]] (= a b)) (map vector (second s) (second d))))}))))))
                  (p/resolved nil) (map-indexed vector cases))]
  (println (count cases) "charts; sync vs async differences:" (frequencies (map :kind @out)))
  (doseq [o (take 2 @out)] (println (pr-str o)))
  (when (seq @out) (js/process.exit 1)))
