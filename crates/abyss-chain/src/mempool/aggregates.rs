//! Counters maintained on every insert/removal so a snapshot never rescans the pool for them.

use super::model::Hot;
use super::views::HISTOGRAM_EDGES;

/// `(time, slab index)`: newest sorts first when the list is kept descending.
pub(super) type RecentKey = (u32, u32);

/// Pool-wide totals, fee histogram, lowest fee rate and the newest transactions.
pub(super) struct Aggregates {
    pub(super) count: u32,
    pub(super) vsize: u64,
    pub(super) fee: u64,
    pub(super) buckets: [u64; HISTOGRAM_EDGES.len()],
    /// Bits of the lowest `fee / vsize` and how many entries share it.
    min_rate: Option<(u64, u32)>,
    recent: Vec<RecentKey>,
    recent_limit: usize,
    /// A removal hit the minimum or a recent entry: rebuild both on demand.
    stale: bool,
}

/// Monotonic (for positive floats) key of a fee rate.
pub(super) fn rate_key(fee: u64, vsize: u32) -> u64 {
    (fee as f64 / f64::from(vsize.max(1))).to_bits()
}

impl Aggregates {
    pub(super) fn new(recent_limit: usize) -> Self {
        Self {
            count: 0,
            vsize: 0,
            fee: 0,
            buckets: [0; HISTOGRAM_EDGES.len()],
            min_rate: None,
            recent: Vec::with_capacity(recent_limit + 1),
            recent_limit,
            stale: false,
        }
    }

    pub(super) fn add(&mut self, idx: u32, h: &Hot) {
        self.count += 1;
        self.vsize += u64::from(h.vsize);
        self.fee += h.fee;
        self.buckets[usize::from(h.bucket)] += u64::from(h.vsize);
        self.note_rate(rate_key(h.fee, h.vsize));
        self.note_recent((h.time, idx));
    }

    pub(super) fn remove(&mut self, idx: u32, h: &Hot) {
        self.count -= 1;
        self.vsize -= u64::from(h.vsize);
        self.fee -= h.fee;
        self.buckets[usize::from(h.bucket)] -= u64::from(h.vsize);
        let key = rate_key(h.fee, h.vsize);
        if let Some((min, n)) = &mut self.min_rate {
            if *min == key {
                *n -= 1;
                self.stale |= *n == 0;
            }
        }
        if let Some(pos) = self.recent.iter().position(|k| *k == (h.time, idx)) {
            self.recent.remove(pos);
            self.stale = true;
        }
    }

    /// Lowest own fee rate in the pool (unrounded); `0.0` when empty. Current after
    /// [`Self::refresh`].
    pub(super) fn min_fee_rate(&self) -> f64 {
        self.min_rate.map_or(0.0, |(bits, _)| f64::from_bits(bits))
    }

    /// Newest-first `(time, idx)` keys, at most `recent_limit`. Current after [`Self::refresh`].
    pub(super) fn recent(&self) -> &[RecentKey] {
        &self.recent
    }

    fn note_rate(&mut self, key: u64) {
        match &mut self.min_rate {
            Some((min, n)) if key == *min => *n += 1,
            Some((min, _)) if key > *min => {}
            slot => *slot = Some((key, 1)),
        }
    }

    fn note_recent(&mut self, key: RecentKey) {
        if self.recent.len() >= self.recent_limit
            && self.recent.last().is_none_or(|last| key < *last)
        {
            return;
        }
        let pos = self.recent.partition_point(|k| *k > key);
        self.recent.insert(pos, key);
        self.recent.truncate(self.recent_limit);
    }

    /// Rebuild the minimum and the recent list if a removal left them stale.
    pub(super) fn refresh(&mut self, hot: &[Hot]) {
        if !self.stale {
            return;
        }
        self.min_rate = None;
        self.recent.clear();
        for (idx, h) in hot.iter().enumerate().filter(|(_, h)| h.live) {
            self.note_rate(rate_key(h.fee, h.vsize));
            self.note_recent((h.time, idx as u32));
        }
        self.stale = false;
    }
}
