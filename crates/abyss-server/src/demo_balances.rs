//! Point-in-time balances of the demo explorer: its address totals, built up over its blocks.

use crate::demo::{BASE_TIME, BLOCK_SPACING};
use abyss_core::api::{AddressInfo, AddressStats, BalanceAt, BalancePoint};
use abyss_core::{BlockHash, ExplorerError};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::time::Duration;
use tokio::time::Instant;

/// How long one demo request waits for an address history, as the engine does.
pub(crate) const DEMO_ADDRESS_BUDGET: Duration = Duration::from_millis(1_500);

/// Demo address histories being read: each takes the same time from the first request for it.
#[derive(Default)]
pub(crate) struct DemoScans {
    time: Duration,
    started: Mutex<HashMap<String, Instant>>,
}

impl DemoScans {
    pub(crate) fn taking(time: Duration) -> Self {
        Self {
            time,
            started: Mutex::default(),
        }
    }

    /// Wait at most `wait` for the history of `address`; true once it is read.
    pub(crate) async fn wait_for(&self, address: &str, wait: Duration) -> bool {
        if self.time.is_zero() {
            return true;
        }
        let now = Instant::now();
        let started = *self.started.lock().entry(address.to_owned()).or_insert(now);
        let ready = started + self.time;
        tokio::time::sleep_until(ready.min(now + wait)).await;
        Instant::now() >= ready
    }
}

/// The height `at` means on the demo chain ending at `tip`.
pub(crate) fn demo_balance_height(at: BalancePoint, tip: u32) -> Result<u32, ExplorerError> {
    let bad = |what: &str| ExplorerError::BadRequest(what.to_owned());
    match at {
        BalancePoint::Tip => Ok(tip),
        BalancePoint::Height(h) if h > tip => Err(bad("height above the tip")),
        BalancePoint::Height(h) => Ok(h),
        BalancePoint::Time(t) => {
            let since = t
                .checked_sub(BASE_TIME)
                .ok_or_else(|| bad("time before the genesis block"))?;
            Ok((since / BLOCK_SPACING).min(tip))
        }
    }
}

/// `value x height / tip`: nothing before the first block, everything at the tip.
fn scaled(value: u64, height: u32, tip: u32) -> u64 {
    value * u64::from(height) / u64::from(tip.max(1))
}

/// The balance after `height`, taken from the address's totals at the tip.
pub(crate) fn demo_balance(
    info: AddressInfo,
    (height, hash): (u32, BlockHash),
    tip: u32,
    complete: bool,
) -> BalanceAt {
    // Nothing is known of a history still being read.
    let totals = if complete {
        info.confirmed
    } else {
        AddressStats::default()
    };
    let mut scan = info.scan;
    scan.complete = complete;
    let funded_sum = scaled(totals.funded_sum, height, tip);
    let spent_sum = scaled(totals.spent_sum, height, tip);
    let tx_count = scaled(u64::from(totals.tx_count), height, tip);
    BalanceAt {
        address: info.address,
        height,
        hash,
        time: BASE_TIME + height * BLOCK_SPACING,
        balance: funded_sum.saturating_sub(spent_sum),
        funded_sum,
        spent_sum,
        tx_count: u32::try_from(tx_count).unwrap_or(u32::MAX),
        scan,
    }
}
