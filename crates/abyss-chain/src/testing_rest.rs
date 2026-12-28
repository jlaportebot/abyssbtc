//! The fake node's binary REST interface.

use crate::error::SourceError;
use crate::sources::SourceResult;
use crate::testing::Faults;
use abyss_core::BlockHash;
use abyss_store::Prevout;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// How the fake node answers `/rest/spenttxouts`. On by default, as a node with `rest=1`.
#[derive(Default)]
pub(crate) struct RestFake {
    /// The node does not serve REST (404).
    pub off: AtomicBool,
    /// Requests made.
    pub calls: AtomicUsize,
    /// Requests still to fail with an error that is not a refusal.
    pub failures: AtomicUsize,
    /// Blocks the node answers 404 for, though REST is on.
    pub missing: Mutex<HashSet<BlockHash>>,
    /// Answers given instead of the true ones.
    pub answers: Mutex<HashMap<BlockHash, Vec<Vec<Prevout>>>>,
}

impl RestFake {
    /// The answer for `hash`: `None` when off, the scripted one or `truth` otherwise.
    pub(crate) fn answer(
        &self,
        hash: &BlockHash,
        truth: impl FnOnce() -> SourceResult<Vec<Vec<Prevout>>>,
    ) -> SourceResult<Option<Vec<Vec<Prevout>>>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if Faults::take(&self.failures) {
            return Err(SourceError::Other("503 warming up".into()));
        }
        if self.off.load(Ordering::SeqCst) {
            return Ok(None);
        }
        if self.missing.lock().contains(hash) {
            return Err(SourceError::NotFound("undo not available".into()));
        }
        let scripted = self.answers.lock().get(hash).cloned();
        scripted.map_or_else(truth, Ok).map(Some)
    }
}
