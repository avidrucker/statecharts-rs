//! W3C SCXML statecharts as plain Rust data.
//!
//! A port of Tony Kay's Clojure library
//! [`fulcrologic/statecharts`](https://github.com/fulcrologic/statecharts).
//! Charts are built from data and closures, the engine is a pure function from
//! memory and event to new memory, and storage, expression evaluation and event
//! delivery can each be replaced.
//!
//! ```
//! use statecharts::{on, state, statechart, Op, Session};
//!
//! let chart = statechart()
//!     .data("n", 0)
//!     .child(state("idle").on("start", "working"))
//!     .child(
//!         state("working")
//!             .handle("inc", |c| Op::assign("n", c.get_i64("n").unwrap_or(0) + 1))
//!             .transition(on("done").target("idle").when(|c| c.get_i64("n") > Some(1))),
//!     )
//!     .build()?;
//!
//! let mut s = Session::start(chart)?;
//! s.send("start")?.send("inc")?.send("done")?;
//! assert!(s.in_state("working")); // the guard held it back
//! s.send("inc")?.send("done")?;
//! assert!(s.in_state("idle"));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! [`Session`] is a convenience. Underneath it, [`Machine::step`] returns new
//! [`WorkingMemory`] and a list of [`Effect`]s, and does nothing else.

mod builder;
mod chart;
mod data;
#[cfg(feature = "scxml")]
mod ecma;
mod event;
mod expr;
mod machine;
mod memory;
#[cfg(feature = "scxml")]
pub mod scxml;
mod session;
pub mod store;
mod viz;

pub use builder::{
    assign_on, choice, deep_history, eventless, final_state, history, on, parallel, state,
    statechart, Binding, Invoke, State, Transition,
};
pub use chart::{Chart, ChartError};
pub use data::{delete_path, get_path, set_path, Data, DataModel, FlatDataModel, Op};
#[cfg(feature = "scxml")]
pub use ecma::EcmaModel;
pub use event::{event_matches, Event, EventKind, SCXML_PROCESSOR};
pub use expr::{
    assign, cancel, expr, foreach, if_else, log, raise, raise_with, script, send, source, try_expr,
    Action, ClosuresOnly, Context, ExecError, ExecutionModel, Expr, IntoActions, IntoOps, Payload,
    SendSpec,
};
pub use machine::{Effect, EngineError, Machine, SendRequest, StartOptions, Step};
pub use memory::WorkingMemory;
pub use serde_json::{json, Value};
pub use session::{
    Clock, EventQueue, ManualClock, MemoryQueue, Session, SessionBuilder, Snapshot, SystemClock,
};
