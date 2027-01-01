(ns oracle.chart
  "Builds a chart from a case of tools/generate_differential.py, as statecharts elements.
  Data reads and writes go to atoms, so every engine runs the same plain functions."
  (:require [com.fulcrologic.statecharts :as sc]
            [com.fulcrologic.statecharts.chart :as chart]
            [com.fulcrologic.statecharts.elements :as e]
            [com.fulcrologic.statecharts.protocols :as sp]
            [com.fulcrologic.statecharts.util :as util]
            [com.fulcrologic.statecharts.event-queue.manually-polled-queue :as mpq]
            [clojure.string :as str]))

;; The harness clock: the manual queue reads the time only through util/now-ms.
(def clock (atom 0))
(alter-var-root #'util/now-ms (constantly (fn [] @clock)))
(def time-step "+100")

;; Child charts of <invoke> content, by key: Tony's invoke takes a registered chart as :src, not inline content, so
;; each harness registers these next to the chart.
(def children (atom {}))

(declare statechart)

(def T (atom "")) (def N (atom 0)) (def X (atom 3))
(defn reset-data! [] (reset! T "") (reset! N 0) (reset! X 3) (reset! clock 0) (reset! children {}))

(defn- kws [s] (mapv keyword (str/split s #" ")))

(defn- cnd [s]
  (when s
    (if-let [[_ id] (re-find #"In\('(.*)'\)" s)]
      (fn [en _] (contains? (::sc/configuration @(::sc/vwmem en)) (keyword id)))
      (if-let [[_ m] (re-find #"X % 2 == (\d)" s)]
        (fn [_ _] (= (js/parseInt m) (mod @X 2)))
        (let [k (js/parseInt (second (re-find #"N < (\d+)" s)))] (fn [_ _] (< @N k)))))))

(def ^:private writes {"(X * 2) % 97" #(mod (* 2 %) 97) "(X + 1) % 97" #(mod (inc %) 97)
                       "(X * 3 + 5) % 97" #(mod (+ 5 (* 3 %)) 97)})

(declare build)
(defn- kids [cs] (keep build cs))

(defn- build [[tag a cs]]
  (let [id (keyword (get a "id"))]
    (case tag
      ("state" "parallel" "final") (apply ({"state" e/state "parallel" e/parallel "final" e/final} tag)
                                          (cond-> {:id id} (get a "initial") (assoc :initial (keyword (get a "initial"))))
                                          (kids cs))
      "onentry" (apply e/on-entry {} (kids cs))
      "onexit" (apply e/on-exit {} (kids cs))
      "initial" (apply e/initial {} (kids cs))
      "history" (apply e/history {:id id :type (keyword (get a "type"))} (kids cs))
      "transition" (apply e/transition
                          (cond-> {}
                            (get a "event") (assoc :event (keyword (get a "event")))
                            (get a "cond") (assoc :cond (cnd (get a "cond")))
                            (get a "target") (assoc :target (kws (get a "target")))
                            (get a "type") (assoc :type (keyword (get a "type"))))
                          (kids cs))
      "raise" (e/raise {:event (keyword (get a "event"))})
      ;; A send's element id is its send id in this library, so ids must be unique: the class has one delayed send.
      "send" (e/send (cond-> {:event (keyword (get a "event"))}
                       (get a "id") (assoc :id (keyword (get a "id")))
                       (= "#_parent" (get a "target")) (assoc :target :_parent)
                       (get a "delay") (assoc :delay (js/parseInt (get a "delay")))))
      "cancel" (e/cancel {:sendid (keyword (get a "sendid"))})
      "invoke" (let [scxml (->> cs (filter #(= "content" (first %))) first (#(nth % 2)) (filter #(= "scxml" (first %))) first)
                     k (keyword (str "child-" (hash scxml)))]
                 (swap! children assoc k (statechart scxml))
                 (e/invoke {:id id :type :statechart :src k}))
      "assign" (case (get a "location")
                 "X" (let [f (get writes (get a "expr"))]
                       (assert f (str "unknown write " (get a "expr")))
                       (e/script {:expr (fn [_ _] (swap! X f) nil)}))
                 "N" (e/script {:expr (fn [_ _] (swap! N inc) nil)})
                 "T" (let [txt (second (re-find #"T \+ '(.*)'" (get a "expr")))]
                       (e/script {:expr (fn [_ _] (swap! T str txt) nil)})))
      "datamodel" nil)))

(defn statechart [tree]
  (let [a (nth tree 1)]
    (apply chart/statechart (cond-> {} (get a "initial") (assoc :initial (keyword (get a "initial")))) (kids (nth tree 2)))))

(defn take-due
  "Takes the earliest due event of session :s off the queue, or nil. One at a time: the queue keeps the rest while
  the session counts as busy."
  [en]
  (let [got (atom nil)]
    (sp/receive-events! (::sc/event-queue en) en (fn [_ ev] (reset! got ev))
                        {:session-id :s ::mpq/session-busy? (fn [_] (some? @got))})
    @got))

(defn observe
  "What the ports record after each step. An ended session is in no state (W3C exitInterpreter)."
  [wm]
  (let [t @T]
    (reset! T "")
    {:states (sort (map name (::sc/configuration wm))) :trace t :running (boolean (::sc/running? wm))}))
