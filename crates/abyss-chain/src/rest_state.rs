//! Whether block resolves ask the node's REST interface, and what was already said about it.

use abyss_core::api::ResolveSource;
use abyss_core::BlockHash;
use parking_lot::Mutex;
use std::collections::HashSet;
use std::time::Duration;
use tokio::time::Instant;

/// How long REST counts as off before it is asked again.
pub(crate) const REST_RETRY: Duration = Duration::from_secs(600);
/// Failed answers in a row after which REST counts as off.
pub(crate) const MAX_FAILURES_IN_ROW: u32 = 3;
/// Blocks remembered as warned about; beyond it the memory starts over.
const WARNED_MAX: usize = 1_024;

#[derive(Default)]
struct Inner {
    /// Since when REST counts as off.
    off_since: Option<Instant>,
    failures_in_row: u32,
    warned: HashSet<BlockHash>,
}

/// The state of the REST interface, as the resolves found it.
#[derive(Default)]
pub(crate) struct RestState {
    inner: Mutex<Inner>,
}

impl RestState {
    /// True when the next resolve should ask REST: it is on, or due to be tried again.
    pub(crate) fn should_ask(&self) -> bool {
        let off_since = self.inner.lock().off_since;
        off_since.is_none_or(|since| since.elapsed() >= REST_RETRY)
    }

    pub(crate) fn source(&self) -> ResolveSource {
        match self.inner.lock().off_since {
            None => ResolveSource::Rest,
            Some(_) => ResolveSource::Rpc,
        }
    }

    /// An answer that fitted its block.
    pub(crate) fn answered(&self) {
        let mut inner = self.inner.lock();
        inner.failures_in_row = 0;
        if inner.off_since.take().is_some() {
            tracing::info!("the node serves REST again: resolving blocks with it");
        }
    }

    /// The node does not serve REST.
    pub(crate) fn refused(&self) {
        if self
            .inner
            .lock()
            .off_since
            .replace(Instant::now())
            .is_none()
        {
            tracing::warn!(
                retry_secs = REST_RETRY.as_secs(),
                "the node serves no REST: resolving blocks with getblock 3"
            );
        }
    }

    /// REST gave no usable answer for `hash`, though it may for other blocks.
    pub(crate) fn missing(&self, hash: BlockHash, reason: &str) {
        if self.first_warning(hash) {
            tracing::warn!(%hash, reason, "no REST answer for this block: using getblock 3");
        }
    }

    /// REST failed for `hash`; several failures in a row count as a refusal.
    pub(crate) fn failed(&self, hash: BlockHash, reason: &str) {
        self.missing(hash, reason);
        let in_row = {
            let mut inner = self.inner.lock();
            inner.failures_in_row = inner.failures_in_row.saturating_add(1);
            inner.failures_in_row
        };
        if in_row >= MAX_FAILURES_IN_ROW {
            self.refused();
        }
    }

    /// True the first time `hash` is warned about.
    fn first_warning(&self, hash: BlockHash) -> bool {
        let mut inner = self.inner.lock();
        if inner.warned.len() >= WARNED_MAX {
            inner.warned.clear();
        }
        inner.warned.insert(hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bitcoin::hashes::Hash;

    fn hash(n: u8) -> BlockHash {
        BlockHash::from_byte_array([n; 32])
    }

    #[test]
    fn warns_once_per_block() {
        let state = RestState::default();
        assert!(state.first_warning(hash(1)));
        assert!(!state.first_warning(hash(1)));
        assert!(state.first_warning(hash(2)));
    }

    #[tokio::test(start_paused = true)]
    async fn is_off_after_failures_in_a_row_until_an_answer_fits() {
        let state = RestState::default();
        for _ in 1..MAX_FAILURES_IN_ROW {
            state.failed(hash(1), "503");
        }
        state.answered();
        for n in 1..MAX_FAILURES_IN_ROW {
            state.failed(hash(n as u8), "503");
        }
        assert_eq!(state.source(), ResolveSource::Rest);
        state.failed(hash(9), "503");
        assert_eq!(state.source(), ResolveSource::Rpc);
        assert!(!state.should_ask());
        tokio::time::advance(REST_RETRY).await;
        assert!(state.should_ask());
        // A probe that fails keeps it off for another interval.
        state.failed(hash(10), "503");
        assert!(!state.should_ask());
        tokio::time::advance(REST_RETRY).await;
        state.answered();
        assert_eq!(state.source(), ResolveSource::Rest);
    }
}
