//! The recorded mempool history (`docs/API.md` "Mempool history"): a sample every 10 s,
//! aggregated into one ring per range. Pure: the clock is always passed in.

use abyss_core::api::{
    HistoryPoint, HistoryRange, MempoolHistory, HISTORY_BANDS, HISTORY_BANDS_MILLI,
};
use std::collections::VecDeque;

/// Seconds between two samples.
pub const SAMPLE_SECONDS: u32 = 10;
/// Fee-rate columns: one below the first bound, one from each bound on.
pub const BAND_COUNT: usize = HISTORY_BANDS.len() + 1;
/// Interval of the persisted records.
const MINUTE: u32 = 60;
/// How long persisted records are kept.
pub(crate) const KEEP_SECONDS: u32 = 30 * 86_400;
/// Words of an encoded interval: the sample count, the two sums, the bands, four rates.
const RECORD_WORDS: usize = 3 + BAND_COUNT + 4;
const WORD: usize = std::mem::size_of::<u64>();
/// Words of a record written with the 12 fee bands that started at 1 sat/vB.
const OLD_BAND_RECORD_WORDS: usize = 3 + 12 + 4;
/// Thousandths of a sat per sat.
const MILLI: u64 = 1_000;

/// The column of a fee rate, sat/vB.
#[must_use]
pub fn band_of(fee: u64, vsize: u32) -> usize {
    let vsize = u64::from(vsize.max(1));
    let fee = fee.saturating_mul(MILLI);
    HISTORY_BANDS_MILLI.partition_point(|&bound| u64::from(bound) * vsize <= fee)
}

/// One sample, or the sum of the samples of an interval.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Interval {
    /// Start of the interval (a sample: the time it was taken).
    pub start: u32,
    /// Samples summed.
    pub samples: u32,
    pub count: u64,
    pub total_fee: u64,
    /// vsize per fee-rate column.
    pub bands: [u64; BAND_COUNT],
    /// Of the last sample: lowest fee rate in the pool and the three estimates.
    pub min_fee_rate: f64,
    pub fastest: f64,
    pub half_hour: f64,
    pub hour: f64,
}

impl Interval {
    /// Add the later samples of `newer`: sums add up, rates are the newest.
    fn absorb(&mut self, newer: &Self) {
        self.samples += newer.samples;
        self.count += newer.count;
        self.total_fee += newer.total_fee;
        for (sum, add) in self.bands.iter_mut().zip(newer.bands) {
            *sum += add;
        }
        self.min_fee_rate = newer.min_fee_rate;
        self.fastest = newer.fastest;
        self.half_hour = newer.half_hour;
        self.hour = newer.hour;
    }

    /// The API point: means over the samples, the total vsize being the sum of the mean columns.
    fn point(&self) -> HistoryPoint {
        let samples = u64::from(self.samples.max(1));
        let mean = |sum: u64| (sum + samples / 2) / samples;
        let bands = self.bands.map(mean);
        HistoryPoint(
            self.start,
            u32::try_from(mean(self.count)).unwrap_or(u32::MAX),
            bands.iter().sum(),
            mean(self.total_fee),
            self.min_fee_rate,
            self.fastest,
            self.half_hour,
            self.hour,
            bands,
        )
    }

    /// The persisted form (without the start, which is the key).
    pub(crate) fn encode(&self) -> Vec<u8> {
        let head = [u64::from(self.samples), self.count, self.total_fee];
        let rates = [self.min_fee_rate, self.fastest, self.half_hour, self.hour];
        head.into_iter()
            .chain(self.bands)
            .chain(rates.map(f64::to_bits))
            .flat_map(u64::to_le_bytes)
            .collect()
    }

    /// Whether `record` was written with the old fee bands, which cannot be told apart again.
    pub(crate) fn has_old_bands(record: &[u8]) -> bool {
        record.len() == OLD_BAND_RECORD_WORDS * WORD
    }

    /// `None` when `record` is not an encoded interval.
    pub(crate) fn decode(start: u32, record: &[u8]) -> Option<Self> {
        if record.len() != RECORD_WORDS * WORD {
            return None;
        }
        let mut words = record
            .chunks_exact(WORD)
            .filter_map(|w| w.try_into().ok().map(u64::from_le_bytes));
        let samples = u32::try_from(words.next()?).ok()?;
        let (count, total_fee) = (words.next()?, words.next()?);
        let mut bands = [0; BAND_COUNT];
        for band in &mut bands {
            *band = words.next()?;
        }
        let mut rate = || words.next().map(f64::from_bits);
        Some(Self {
            start,
            samples,
            count,
            total_fee,
            bands,
            min_fee_rate: rate()?,
            fastest: rate()?,
            half_hour: rate()?,
            hour: rate()?,
        })
    }
}

/// The intervals of one range, oldest first.
struct Ring {
    range: HistoryRange,
    intervals: VecDeque<Interval>,
}

impl Ring {
    fn add(&mut self, sample: &Interval) {
        let step = self.range.step();
        let start = sample.start - sample.start % step;
        match self.intervals.back_mut() {
            Some(last) if last.start == start => last.absorb(sample),
            // A clock that stepped back adds nothing rather than disorder the ring.
            Some(last) if last.start > start => return,
            _ => self.intervals.push_back(Interval { start, ..*sample }),
        }
        let capacity = (self.range.seconds() / step) as usize + 1;
        while self.intervals.len() > capacity {
            self.intervals.pop_front();
        }
    }

    /// The completed intervals of the range as of `now`.
    fn render(&self, now: u32) -> MempoolHistory {
        let step = self.range.step();
        let to = (now - now % step).saturating_sub(step);
        let from = (to + step).saturating_sub(self.range.seconds());
        MempoolHistory {
            range: self.range,
            step,
            from,
            to,
            bands: HISTORY_BANDS.to_vec(),
            points: self
                .intervals
                .iter()
                .filter(|i| i.start >= from && i.start <= to)
                .map(Interval::point)
                .collect(),
        }
    }
}

/// The rings of every range.
pub struct History {
    rings: [Ring; 4],
    /// Start of the newest minute handed out for persisting.
    persisted: u32,
    /// The persisted records have been loaded.
    restored: bool,
}

impl Default for History {
    fn default() -> Self {
        let ring = |range| Ring {
            range,
            intervals: VecDeque::new(),
        };
        Self {
            rings: HistoryRange::ALL.map(ring),
            persisted: 0,
            restored: false,
        }
    }
}

impl History {
    /// Add one sample taken at `sample.start`.
    pub fn add(&mut self, sample: &Interval) {
        for ring in &mut self.rings {
            ring.add(sample);
        }
    }

    /// Restore persisted minutes, oldest first. The 10 s ring cannot be rebuilt from them and
    /// stays empty.
    pub fn restore(&mut self, minutes: impl IntoIterator<Item = Interval>) {
        self.restored = true;
        for minute in minutes {
            let coarse = |r: &&mut Ring| r.range.step() >= MINUTE;
            for ring in self.rings.iter_mut().filter(coarse) {
                ring.add(&minute);
            }
            self.persisted = self.persisted.max(minute.start);
        }
    }

    /// Estimated heap bytes of the rings.
    #[must_use]
    pub fn estimated_bytes(&self) -> usize {
        let slots: usize = self.rings.iter().map(|r| r.intervals.capacity()).sum();
        slots * std::mem::size_of::<Interval>()
    }

    /// Whether [`Self::restore`] has run.
    #[must_use]
    pub fn is_restored(&self) -> bool {
        self.restored
    }

    /// The newest minute that is over as of `now`, once.
    pub fn closed_minute(&mut self, now: u32) -> Option<Interval> {
        let ring = self.rings.iter().find(|r| r.range.step() == MINUTE)?;
        let minute = ring
            .intervals
            .iter()
            .rev()
            .find(|i| i.start + MINUTE <= now)?;
        if minute.start <= self.persisted {
            return None;
        }
        self.persisted = minute.start;
        Some(*minute)
    }

    /// `GET /api/mempool/history` as of `now`.
    #[must_use]
    pub fn render(&self, range: HistoryRange, now: u32) -> MempoolHistory {
        let ring = self.rings.iter().find(|r| r.range == range);
        ring.unwrap_or(&self.rings[0]).render(now)
    }
}

#[cfg(test)]
mod tests;
