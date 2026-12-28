//! The replacement record plus the span it is complete over.

use crate::mempool::replacements::{Replacement, Replacements, KEPT_SECS, MAX_RECORDS};
use abyss_core::{BlockHash, Txid};
use rustc_hash::{FxHashMap, FxHashSet};

/// A silence longer than this, in seconds, means replacements may have been missed.
pub(crate) const MAX_GAP_SECS: u32 = 600;
/// Most versions whose whereabouts are remembered, of each kind; all are forgotten beyond it.
const MAX_REMEMBERED: usize = 20_000;

/// The record and since when it has run without a gap.
#[derive(Debug, Default)]
pub(crate) struct Recorder {
    pub(crate) record: Replacements,
    since: u32,
    /// When the pool was last known to be in touch with the node; 0 before that.
    alive: u32,
    /// The block each version was last seen mined in: spares asking the node again. Only
    /// true while that block is on the best chain, which the reader checks.
    mined: FxHashMap<Txid, (u32, BlockHash)>,
    /// Versions a lookup found in no block: spares asking the index again until a block holds
    /// them. A lookup that raced a block can leave a mined one here, so `mined` is asked first.
    absent: FxHashSet<Txid>,
}

impl Recorder {
    /// Take over what an earlier run stored: its records, oldest first, and its mark.
    pub(crate) fn restored(
        records: Vec<Replacement>,
        first: u64,
        mark: Option<(u32, u32)>,
    ) -> Self {
        let mut record = Replacements::starting_at(first);
        for replacement in records {
            record.add(replacement);
        }
        let (since, alive) = mark.unwrap_or_default();
        Self {
            record,
            since,
            alive,
            mined: FxHashMap::default(),
            absent: FxHashSet::default(),
        }
    }

    /// Remember that the block at `height` with `hash` holds the recorded `txid`.
    pub(crate) fn note_mined(&mut self, txid: Txid, height: u32, hash: BlockHash) {
        self.absent.remove(&txid);
        if !self.record.knows(&txid) {
            return;
        }
        if self.mined.len() >= MAX_REMEMBERED {
            self.mined.clear();
            self.mined.shrink_to_fit();
        }
        self.mined.insert(txid, (height, hash));
    }

    /// The height and hash of the block `txid` was last seen in.
    pub(crate) fn mined_in(&self, txid: &Txid) -> Option<(u32, BlockHash)> {
        self.mined.get(txid).copied()
    }

    /// The pool was in touch with the node at `at`; returns the mark to keep.
    pub(crate) fn beat(&mut self, at: u32) -> (u32, u32) {
        if self.alive == 0 || at.saturating_sub(self.alive) > MAX_GAP_SECS {
            self.since = at;
        }
        self.alive = self.alive.max(at);
        (self.since, self.alive)
    }

    /// Remember that no block holds `txid`.
    pub(crate) fn note_absent(&mut self, txid: Txid) {
        if self.absent.len() >= MAX_REMEMBERED {
            self.absent.clear();
            self.absent.shrink_to_fit();
        }
        self.absent.insert(txid);
    }

    /// Rough heap footprint in bytes (`record`, `mined` and `absent`).
    pub(crate) fn estimated_bytes(&self) -> usize {
        use std::mem::size_of;
        let mined = self.mined.capacity() * (size_of::<(Txid, (u32, BlockHash))>() + 1);
        let absent = self.absent.capacity() * (size_of::<Txid>() + 1);
        self.record.estimated_bytes() + mined + absent
    }

    /// True when a lookup found `txid` in no block and none has held it since.
    pub(crate) fn is_absent(&self, txid: &Txid) -> bool {
        self.absent.contains(txid)
    }

    /// The time from which the record is complete, as seen at `now`.
    pub(crate) fn since(&self, now: u32) -> u32 {
        if self.alive == 0 || now.saturating_sub(self.alive) > MAX_GAP_SECS {
            return now;
        }
        // Neither what expired nor what the size bound dropped is still here.
        let kept = self.since.max(now.saturating_sub(KEPT_SECS));
        let full = self.record.len() >= MAX_RECORDS;
        let dropped = self.record.oldest().filter(|_| full);
        kept.max(dropped.map_or(0, |(at, _)| at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mempool::replacements::VersionFacts;
    use bitcoin::hashes::Hash;

    #[test]
    fn a_restart_of_a_minute_is_no_gap_and_a_long_silence_is() {
        let mut first = Recorder::default();
        assert_eq!(first.since(50), 50, "nothing recorded yet");
        assert_eq!(first.beat(1_000), (1_000, 1_000));
        let mark = first.beat(1_300);
        let mut second = Recorder::restored(Vec::new(), 0, Some(mark));
        assert_eq!(second.beat(1_360), (1_000, 1_360));
        assert_eq!(second.since(1_400), 1_000);
        assert_eq!(second.since(1_361 + MAX_GAP_SECS), 1_361 + MAX_GAP_SECS);
        assert_eq!(second.beat(2_000), (2_000, 2_000));
    }

    #[test]
    fn completeness_reaches_no_further_back_than_what_is_kept() {
        let now = 10 * KEPT_SECS;
        let mut long = Recorder::restored(Vec::new(), 0, Some((1_000, now)));
        assert_eq!(long.since(now), now - KEPT_SECS);
        for n in 0..MAX_RECORDS as u32 {
            long.record.add(replacement(n, now - 100));
        }
        assert_eq!(long.since(now), now - 100);
    }

    #[test]
    fn estimated_bytes_tracks_records_and_overflow_caps_mined_and_absent() {
        let mut recorder = Recorder::default();
        assert_eq!(recorder.estimated_bytes(), 0);
        let edge = replacement(0, 1_000);
        let known = edge.old.txid;
        recorder.record.add(edge);
        let base = recorder.estimated_bytes();
        assert!(base > 0);
        for n in 0..MAX_REMEMBERED as u32 {
            let mut bytes = [3u8; 32];
            bytes[..4].copy_from_slice(&n.to_le_bytes());
            let txid = Txid::from_byte_array(bytes);
            recorder.note_absent(txid);
            recorder.record.add(replacement(n + 1, 1_000));
            let recorded = replacement(n + 1, 1_000).old.txid;
            recorder.note_mined(recorded, n, BlockHash::all_zeros());
        }
        let full = recorder.estimated_bytes();
        assert!(full > base);
        assert_eq!(recorder.mined.len(), MAX_REMEMBERED);
        assert_eq!(recorder.absent.len(), MAX_REMEMBERED);
        recorder.note_mined(known, 1, BlockHash::all_zeros());
        recorder.note_absent(Txid::from_byte_array([9u8; 32]));
        assert_eq!(recorder.mined.len(), 1);
        assert_eq!(recorder.absent.len(), 1);
        assert!(recorder.estimated_bytes() < full);
    }

    fn replacement(n: u32, at: u32) -> Replacement {
        let side = |tag: u8| {
            let mut bytes = [tag; 32];
            bytes[..4].copy_from_slice(&n.to_le_bytes());
            VersionFacts {
                txid: Txid::from_byte_array(bytes),
                fee: Some(1),
                vsize: 1,
                value_out: 1,
                first_seen: at,
                signalled: true,
            }
        };
        Replacement {
            at,
            old: side(1),
            new: side(2),
            evicted_with: None,
        }
    }
}
