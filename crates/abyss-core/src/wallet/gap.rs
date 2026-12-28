//! The gap limit as a state machine without I/O: it says which addresses to look at next and
//! is told which of them were used. The gap counts after the last used index, per chain.

use super::key::Chain;

#[cfg(test)]
mod tests;

/// The gap when a request names none (BIP44).
pub const DEFAULT_GAP: u32 = 20;
/// The largest gap a request may ask for.
pub const MAX_GAP: u32 = 100;
/// The most used addresses a wallet may have; the scan stops once it has found more.
pub const MAX_USED_ADDRESSES: u32 = 1_000;

/// Where one chain's scan stands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChainProgress {
    /// Addresses handed out to be looked at: indices `0..scanned`.
    pub scanned: u32,
    /// How many of them were used.
    pub used: u32,
    /// The highest used index.
    pub last_used: Option<u32>,
}

impl ChainProgress {
    /// The first index after every used one.
    #[must_use]
    pub fn next_unused(&self) -> u32 {
        self.last_used.map_or(0, |last| last.saturating_add(1))
    }
}

/// The discovery of one wallet's used addresses over both chains.
#[derive(Debug, Clone)]
pub struct GapScan {
    gap: u32,
    chains: [ChainProgress; 2],
}

impl GapScan {
    /// A scan that stops after `gap` unused addresses in a row (`1..=MAX_GAP`, clamped).
    #[must_use]
    pub fn new(gap: u32) -> Self {
        Self {
            gap: gap.clamp(1, MAX_GAP),
            chains: [ChainProgress::default(); 2],
        }
    }

    /// The addresses to look at next, receive first, by index; empty when the scan is over.
    /// Everything returned counts as scanned: report the used ones with [`Self::mark_used`]
    /// before asking again.
    pub fn next_batch(&mut self) -> Vec<(Chain, u32)> {
        let mut batch = Vec::new();
        if self.is_too_large() {
            return batch;
        }
        for (chain, progress) in Chain::BOTH.into_iter().zip(self.chains.iter_mut()) {
            let end = progress.next_unused().saturating_add(self.gap);
            batch.extend((progress.scanned..end).map(|index| (chain, index)));
            progress.scanned = progress.scanned.max(end);
        }
        batch
    }

    /// Note that these addresses of the last batch were used; name each once.
    pub fn mark_used(&mut self, used: impl IntoIterator<Item = (Chain, u32)>) {
        for (chain, index) in used {
            let progress = &mut self.chains[chain as usize];
            progress.used += 1;
            progress.last_used = progress.last_used.max(Some(index));
        }
    }

    /// The progress of one chain.
    #[must_use]
    pub fn chain(&self, chain: Chain) -> ChainProgress {
        self.chains[chain as usize]
    }

    /// Used addresses found so far, both chains.
    #[must_use]
    pub fn used_count(&self) -> u32 {
        self.chains.iter().map(|c| c.used).sum()
    }

    /// True once more than [`MAX_USED_ADDRESSES`] were found.
    #[must_use]
    pub fn is_too_large(&self) -> bool {
        self.used_count() > MAX_USED_ADDRESSES
    }
}
