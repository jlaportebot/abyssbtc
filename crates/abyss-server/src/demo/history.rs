//! The demo's mempool history: a day's rhythm with one gap, aggregated by the engine's own code.

use super::{DemoExplorer, BASE_TIME, BLOCK_SPACING};
use abyss_chain::history::{History, Interval, BAND_COUNT};
use abyss_core::api::{HistoryRange, MempoolHistory};

/// A gap (as after a restart) this long ago and this long, so that clients see one.
const GAP_AGO: u32 = 6 * 3_600;
const GAP_SECONDS: u32 = 1_800;
const DAY: u32 = 86_400;
/// The demo pool's fee floor, sat/vB.
const DEMO_FLOOR: f64 = 0.1;
/// Relative vsize of each band: almost all below 1 sat/vB, a few high payers.
const BAND_WEIGHTS: [u64; BAND_COUNT] = [0, 250, 700, 110, 60, 35, 25, 18, 10, 5, 3, 2, 1, 1, 1];

/// The sample of the demo pool at `at`: fuller in the middle of each day.
fn demo_sample(at: u32) -> Interval {
    let into_day = at % DAY;
    let swell = u64::from(into_day.min(DAY - into_day) / 600);
    let mut bands = [0; BAND_COUNT];
    for (weight, band) in BAND_WEIGHTS.iter().zip(&mut bands) {
        *band = (swell + 10) * weight * 100;
    }
    let vsize: u64 = bands.iter().sum();
    let rate = DEMO_FLOOR * (1.0 + (swell / 24) as f64);
    Interval {
        start: at,
        samples: 1,
        count: vsize / 250,
        total_fee: vsize / 4,
        bands,
        min_fee_rate: DEMO_FLOOR,
        fastest: rate * 2.0,
        half_hour: rate * 1.5,
        hour: rate,
    }
}

impl DemoExplorer {
    /// The history ending at the demo chain's own time.
    pub(super) fn demo_history(&self, range: HistoryRange) -> MempoolHistory {
        let now = BASE_TIME + self.tip_height() * BLOCK_SPACING;
        let step = range.step();
        let newest = now - now % step;
        let gap = now - GAP_AGO..now - GAP_AGO + GAP_SECONDS;
        let mut history = History::default();
        for i in (1..=range.seconds() / step).rev() {
            let at = newest - i * step;
            if !gap.contains(&at) {
                history.add(&demo_sample(at));
            }
        }
        history.render(range, now)
    }
}
