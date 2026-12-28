//! Abyss Trace: multi-hop fund-flow tracing. See `docs/ARCHITECTURE.md` §9.
//!
//! [`start_trace`] walks the transaction graph from a root txid, breadth first, against any
//! [`TraceSource`] and streams [`TraceEvent`]s (graph fragments, progress, done).

pub mod analysis;
pub mod exposure;
mod finalize;
mod graph;
mod heuristics;
mod params;
mod source;
mod walk;

pub use analysis::analyze;
pub use params::{Direction, TraceParams};
pub use source::{ExplorerSource, TraceSource};
pub use walk::{start_trace, TraceEvent};
