//! Address flows (`GET /api/address/:addr/flows`): who an address received from and paid to.
//!
//! [`allocate`] attributes the sats of one transaction, [`assemble`] sums those results into the
//! answer, and the engine job (`job`) produces them progressively. The rules are in `docs/API.md`
//! ("Address flows").

mod allocate;
#[cfg(test)]
mod engine_tests;
mod history;
mod job;
mod query;
mod resolve;
mod summarize;
#[cfg(test)]
mod testkit;

pub use allocate::{allocate, FlowPart, TxFlow};
pub use summarize::{assemble, FlowRow};

pub(crate) use job::FlowEngine;
