;; Runs each case on the sync engine and compares every step with what the ports recorded.
;; Usage: nbb --classpath src:stubs:cljs diff.cljs CASES.json [OUT.json]
(ns diff
  (:require [com.fulcrologic.statecharts :as sc] [com.fulcrologic.statecharts.simple :as simple]
            [com.fulcrologic.statecharts.protocols :as sp] [taoensso.timbre :as log]
            [oracle.chart :as oc] ["fs" :as fs]))

(def args *command-line-args*)
(def cases (js->clj (js/JSON.parse (fs/readFileSync (first args) "utf8"))))
(def out (atom []))

(doseq [[i {:strs [tree events steps]}] (map-indexed vector cases)]
  (oc/reset-data!) (reset! log/errors [])
  (try
    (let [en (simple/strict-env) _ (simple/register! en :c (oc/statechart tree))
          _ (doseq [[k c] @oc/children] (simple/register! en k c)) pr (::sc/processor en)]
      (loop [evs (cons nil events) exp steps wm nil]
        (when (seq evs)
          (let [ev (first evs)
                wm (cond (nil? ev) (sp/start! pr en :c {::sc/session-id :s})
                         (= ev oc/time-step) (do (swap! oc/clock + 100) wm)
                         :else (sp/process-event! pr en wm (keyword ev)))
                ;; Deliver due queued events one at a time, as the other harnesses do.
                wm (loop [wm wm n 0]
                     (assert (< n 100) "more than 100 queued events in one step")
                     (if-let [qe (and (::sc/running? wm) (oc/take-due en))]
                       (recur (sp/process-event! pr en wm qe) (inc n))
                       wm))
                got (oc/observe wm)
                x (first exp)
                want {:states (get x "states") :trace (get x "trace") :running (get x "running")}]
            (if (= got want)
              (when (:running want) (recur (rest evs) (rest exp) wm))
              (swap! out conj {:case i :event (first evs) :left (count evs) :clojure got :ports want
                               :log (take 3 @log/errors)}))))))
    (catch :default x (swap! out conj {:case i :throw (str (.-message x))}))))

(println (count cases) "charts," (count @out) "differ from the ports")
(when-let [f (second args)] (fs/writeFileSync f (js/JSON.stringify (clj->js @out) nil 1)))
(doseq [d (take 3 @out)] (println (pr-str d)))
(when (seq @out) (js/process.exit 1))
