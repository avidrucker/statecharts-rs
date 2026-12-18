//! A validated chart, indexed for execution.
//!
//! States are stored in document order (pre-order), so a state's index *is* its
//! document position and its descendants are the contiguous range
//! `index + 1..end`. Sorting by index gives entry order, the reverse gives exit
//! order, and descendant checks are two comparisons.

use std::collections::{BTreeSet, HashMap};
use std::fmt;

use crate::builder::{Binding, Invoke, Kind, State, Transition};
use crate::expr::{Action, Expr, Payload};

/// Why a chart was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChartError {
    /// Two states share an id.
    DuplicateId(String),
    /// The chart has no states.
    Empty,
    /// A transition, initial or history target does not exist.
    UnknownTarget {
        /// The referring state.
        state: String,
        /// The missing id.
        target: String,
    },
    /// An initial or history target lies outside the state it belongs to.
    TargetOutside {
        /// The referring state.
        state: String,
        /// The offending id.
        target: String,
    },
    /// Two targets of one transition cannot be active together.
    ConflictingTargets {
        /// The referring state.
        state: String,
        /// The offending pair.
        targets: (String, String),
    },
    /// The state breaks a structural rule.
    Invalid {
        /// The offending state.
        state: String,
        /// The rule.
        reason: &'static str,
    },
}

impl fmt::Display for ChartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChartError::DuplicateId(id) => write!(f, "duplicate state id {id:?}"),
            ChartError::Empty => f.write_str("the chart has no states"),
            ChartError::UnknownTarget { state, target } => {
                write!(f, "state {state:?} refers to unknown state {target:?}")
            }
            ChartError::TargetOutside { state, target } => {
                write!(f, "target {target:?} must be a descendant of {state:?}")
            }
            ChartError::ConflictingTargets { state, targets: (a, b) } => {
                write!(
                    f,
                    "state {state:?} has targets {a:?} and {b:?}, which cannot both be active"
                )
            }
            ChartError::Invalid { state, reason } => write!(f, "state {state:?}: {reason}"),
        }
    }
}

impl std::error::Error for ChartError {}

#[derive(Debug)]
pub(crate) struct Trans {
    /// The index of the first state written after this transition.
    pub before: usize,
    pub event: Option<String>,
    pub cond: Option<Expr>,
    pub label: Option<String>,
    pub internal: bool,
    pub targets: Vec<usize>,
    pub content: Vec<Action>,
}

#[derive(Debug)]
pub(crate) struct Node {
    pub id: String,
    pub kind: Kind,
    pub parent: Option<usize>,
    /// One past the last descendant.
    pub end: usize,
    /// Child states, without history pseudo-states.
    pub children: Vec<usize>,
    pub histories: Vec<usize>,
    pub transitions: Vec<Trans>,
    pub initial: Trans,
    pub on_entry: Vec<Vec<Action>>,
    pub on_exit: Vec<Vec<Action>>,
    pub data: Vec<(String, Expr)>,
    pub done_data: Option<Payload>,
    pub invokes: Vec<Invoke>,
}

/// A validated, immutable chart. Share one between sessions with an `Arc`.
#[derive(Debug)]
pub struct Chart {
    name: String,
    binding: Binding,
    nodes: Vec<Node>,
    index: HashMap<String, usize>,
}

pub(crate) const ROOT: usize = 0;
const ROOT_ID: &str = "#root";

impl Chart {
    pub(crate) fn new(root: State) -> Result<Self, ChartError> {
        if root.kind != Kind::Root {
            return Err(ChartError::Invalid {
                state: root.id,
                reason: "only a statechart() can be built",
            });
        }
        let mut chart = Chart {
            name: root.name.clone(),
            binding: root.binding,
            nodes: Vec::new(),
            index: HashMap::new(),
        };
        // Pass 1 assigns indices; pass 2 resolves ids, which may point forward.
        let mut pending = Vec::new();
        chart.add(root, None, 0, &mut pending)?;
        for (i, (initial, initial_content, transitions)) in pending.into_iter().enumerate() {
            chart.resolve(i, initial, initial_content, transitions)?;
        }
        chart.check()?;
        Ok(chart)
    }

    #[allow(clippy::type_complexity)]
    fn add(
        &mut self,
        s: State,
        parent: Option<usize>,
        position: usize,
        pending: &mut Vec<(Vec<String>, Vec<Action>, Vec<Transition>)>,
    ) -> Result<usize, ChartError> {
        let i = self.nodes.len();
        let id = match parent {
            None => ROOT_ID.to_string(),
            Some(p) if s.id.is_empty() => format!("{}.{position}", self.nodes[p].id),
            Some(_) => s.id,
        };
        if self.index.insert(id.clone(), i).is_some() {
            return Err(ChartError::DuplicateId(id));
        }
        self.nodes.push(Node {
            id,
            kind: s.kind,
            parent,
            end: i + 1,
            children: Vec::new(),
            histories: Vec::new(),
            transitions: Vec::new(),
            initial: Trans {
                before: 0,
                event: None,
                cond: None,
                label: None,
                internal: false,
                targets: Vec::new(),
                content: Vec::new(),
            },
            on_entry: s.on_entry,
            on_exit: s.on_exit,
            data: s.data,
            done_data: s.done_data,
            invokes: s.invokes,
        });
        pending.push((s.initial, s.initial_content, s.transitions));
        // Transitions are stored by ascending slot. Each slot becomes the index of the
        // state that is written next.
        let mut placed = 0;
        for (position, child) in s.children.into_iter().enumerate() {
            while pending[i].2.get(placed).is_some_and(|t| t.slot == position) {
                pending[i].2[placed].slot = self.nodes.len();
                placed += 1;
            }
            let history = matches!(child.kind, Kind::ShallowHistory | Kind::DeepHistory);
            let c = self.add(child, Some(i), position, pending)?;
            let node = &mut self.nodes[i];
            if history { &mut node.histories } else { &mut node.children }.push(c);
        }
        for t in &mut pending[i].2[placed..] {
            t.slot = self.nodes.len();
        }
        self.nodes[i].end = self.nodes.len();
        Ok(i)
    }

    fn resolve(
        &mut self,
        i: usize,
        initial: Vec<String>,
        initial_content: Vec<Action>,
        transitions: Vec<Transition>,
    ) -> Result<(), ChartError> {
        let lookup = |targets: Vec<String>| {
            targets
                .into_iter()
                .map(|t| {
                    self.index.get(&t).copied().ok_or_else(|| ChartError::UnknownTarget {
                        state: self.nodes[i].id.clone(),
                        target: t,
                    })
                })
                .collect::<Result<Vec<_>, _>>()
        };
        let mut initial = lookup(initial)?;
        if initial.is_empty() && self.is_compound(i) {
            initial.push(self.nodes[i].children[0]);
        }
        let transitions = transitions
            .into_iter()
            .map(|t| {
                Ok(Trans {
                    before: t.slot,
                    event: t.event,
                    cond: t.cond,
                    label: t.label,
                    internal: t.internal,
                    targets: lookup(t.targets)?,
                    content: t.content,
                })
            })
            .collect::<Result<_, ChartError>>()?;
        let node = &mut self.nodes[i];
        node.initial.targets = initial;
        node.initial.content = initial_content;
        node.transitions = transitions;
        Ok(())
    }

    fn check(&self) -> Result<(), ChartError> {
        if self.nodes[ROOT].children.is_empty() {
            return Err(ChartError::Empty);
        }
        for (i, n) in self.nodes.iter().enumerate() {
            let invalid = |reason| Err(ChartError::Invalid { state: n.id.clone(), reason });
            let inside = |t: &Trans, scope: usize| match t
                .targets
                .iter()
                .find(|&&x| !self.is_descendant(x, scope))
            {
                Some(&x) => Err(ChartError::TargetOutside {
                    state: self.nodes[scope].id.clone(),
                    target: self.nodes[x].id.clone(),
                }),
                None => Ok(()),
            };
            inside(&n.initial, i)?;
            self.check_targets(i, &n.initial)?;
            match n.kind {
                Kind::ShallowHistory | Kind::DeepHistory => {
                    if n.end != i + 1 {
                        return invalid("a history state cannot have children");
                    }
                    let [t] = n.transitions.as_slice() else {
                        return invalid("a history state needs exactly one default transition");
                    };
                    if t.event.is_some() || t.cond.is_some() || t.targets.is_empty() {
                        return invalid(
                            "a history default needs a target and no event or condition",
                        );
                    }
                    // Siblings could refer to each other and never resolve.
                    if t.targets
                        .iter()
                        .any(|&x| self.is_history(x) && self.nodes[x].parent == n.parent)
                    {
                        return invalid("a history default cannot be a history of the same state");
                    }
                    inside(t, n.parent.unwrap_or(ROOT))?;
                }
                Kind::Final if n.end != i + 1 || !n.transitions.is_empty() => {
                    return invalid("a final state cannot have children or transitions");
                }
                Kind::Final if !n.invokes.is_empty() => {
                    return invalid("a final state cannot invoke");
                }
                // SCXML 3.4: a parallel's regions are states; a final there would end it early.
                Kind::Final if n.parent.is_some_and(|p| self.nodes[p].kind == Kind::Parallel) => {
                    return invalid("a final state cannot be a child of a parallel state");
                }
                Kind::Parallel if !n.initial.targets.is_empty() => {
                    return invalid("a parallel state enters every child and has no initial");
                }
                Kind::Root if !n.invokes.is_empty() => {
                    return invalid("the root cannot invoke; wrap its children in a state");
                }
                _ => {}
            }
            if n.done_data.is_some() && n.kind != Kind::Final {
                return invalid("only a final state can have done_data");
            }
            for t in &n.transitions {
                if t.event.is_none() && t.cond.is_none() && t.targets.is_empty() {
                    return invalid("a transition needs an event, a condition or a target");
                }
                self.check_targets(i, t)?;
            }
        }
        Ok(())
    }

    fn check_targets(&self, state: usize, t: &Trans) -> Result<(), ChartError> {
        for (k, &a) in t.targets.iter().enumerate() {
            for &b in &t.targets[k + 1..] {
                let nested = a == b || self.is_descendant(a, b) || self.is_descendant(b, a);
                let common = self.ancestors(a, None).find(|&x| self.is_descendant(b, x));
                let orthogonal = common.is_some_and(|x| self.nodes[x].kind == Kind::Parallel);
                if !nested && !orthogonal {
                    return Err(ChartError::ConflictingTargets {
                        state: self.nodes[state].id.clone(),
                        targets: (self.nodes[a].id.clone(), self.nodes[b].id.clone()),
                    });
                }
            }
        }
        Ok(())
    }

    /// The chart's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Every state id in document order, including history states.
    pub fn state_ids(&self) -> impl Iterator<Item = &str> {
        self.nodes[1..].iter().map(|n| n.id.as_str())
    }

    pub(crate) fn binding(&self) -> Binding {
        self.binding
    }

    pub(crate) fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    pub(crate) fn node(&self, i: usize) -> &Node {
        &self.nodes[i]
    }

    pub(crate) fn index_of(&self, id: &str) -> Option<usize> {
        self.index.get(id).copied()
    }

    pub(crate) fn is_history(&self, i: usize) -> bool {
        matches!(self.nodes[i].kind, Kind::ShallowHistory | Kind::DeepHistory)
    }

    pub(crate) fn is_atomic(&self, i: usize) -> bool {
        self.nodes[i].children.is_empty() && !self.is_history(i)
    }

    pub(crate) fn is_parallel(&self, i: usize) -> bool {
        self.nodes[i].kind == Kind::Parallel
    }

    /// Compound states include the root.
    pub(crate) fn is_compound(&self, i: usize) -> bool {
        matches!(self.nodes[i].kind, Kind::State | Kind::Root) && !self.nodes[i].children.is_empty()
    }

    pub(crate) fn is_descendant(&self, i: usize, ancestor: usize) -> bool {
        ancestor < i && i < self.nodes[ancestor].end
    }

    /// Proper ancestors, nearest first, stopping before `stop`.
    pub(crate) fn ancestors(
        &self,
        i: usize,
        stop: Option<usize>,
    ) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(self.nodes[i].parent, |&p| self.nodes[p].parent)
            .take_while(move |&p| Some(p) != stop)
    }

    /// The members of `set` strictly below `ancestor`.
    pub(crate) fn descendants_in<'s>(
        &self,
        set: &'s BTreeSet<usize>,
        ancestor: usize,
    ) -> impl DoubleEndedIterator<Item = usize> + 's {
        set.range(ancestor + 1..self.nodes[ancestor].end).copied()
    }
}
