//! Large transfers: confirmed ones from the profile index, unconfirmed ones from the pool
//! snapshot. No store read and no walk of the pool per request.

use crate::core::Core;
use abyss_core::api::MempoolTx;
use abyss_core::fee::fee_rate;
use abyss_core::profile::{BlockProfile, LargeTx};
use abyss_core::transfers::{Transfer, TransferScope, Transfers, TRANSFER_BLOCKS};
use rustc_hash::FxHashSet;
use std::sync::Arc;

impl Core {
    /// `Explorer::transfers`. Takes a short read lock: run it off async workers.
    pub(crate) fn transfers(&self, min_value: u64, scope: TransferScope, limit: u32) -> Transfers {
        let to = self.headers.tip().height;
        let from = to.saturating_sub(TRANSFER_BLOCKS - 1);
        let blocks = self.profile_index.range(from, to);
        let confirmed = match scope {
            TransferScope::Mempool => Vec::new(),
            _ => confirmed_transfers(&blocks, min_value, limit as usize),
        };
        let pool = match scope {
            TransferScope::Blocks => Vec::new(),
            _ => pool_transfers(&self.mempool.snapshot().large, &confirmed, min_value),
        };
        let mut transfers = pool;
        transfers.extend(confirmed);
        transfers.truncate(limit as usize);
        Transfers {
            min_value,
            scope,
            blocks_from: from,
            blocks_to: to,
            blocks_known: u32::try_from(blocks.len()).unwrap_or(u32::MAX),
            transfers,
        }
    }
}

/// Up to `limit` rows from `blocks` (ascending), highest block first, largest `moved` first
/// within one.
fn confirmed_transfers(
    blocks: &[Arc<BlockProfile>],
    min_value: u64,
    limit: usize,
) -> Vec<Transfer> {
    // `largest` is already ordered by `moved`.
    blocks
        .iter()
        .rev()
        .flat_map(|block| {
            let large = block.largest.iter();
            large
                .filter(move |tx| moved(tx) >= min_value)
                .map(move |tx| confirmed_row(block, tx))
        })
        .take(limit)
        .collect()
}

fn moved(tx: &LargeTx) -> u64 {
    tx.value_out.saturating_sub(tx.to_self)
}

fn confirmed_row(block: &BlockProfile, tx: &LargeTx) -> Transfer {
    Transfer {
        txid: tx.txid,
        value_out: tx.value_out,
        to_self: Some(tx.to_self),
        moved: moved(tx),
        fee: tx.fee,
        fee_rate: fee_rate(tx.fee, u64::from(tx.vsize)),
        vsize: tx.vsize,
        n_in: Some(tx.n_in),
        n_out: Some(tx.n_out),
        time: block.time,
        height: Some(block.height),
        block_hash: Some(block.hash),
    }
}

/// The pool's rows, newest first, without those `confirmed` already lists (the pool snapshot
/// may be a moment behind a new block).
fn pool_transfers(large: &[MempoolTx], confirmed: &[Transfer], min_value: u64) -> Vec<Transfer> {
    let listed: FxHashSet<_> = confirmed.iter().map(|t| t.txid).collect();
    let mut rows: Vec<Transfer> = large
        .iter()
        .filter(|tx| tx.value_out >= min_value && !listed.contains(&tx.txid))
        .map(pool_row)
        .collect();
    rows.sort_by(|a, b| b.time.cmp(&a.time).then(b.moved.cmp(&a.moved)));
    rows
}

fn pool_row(tx: &MempoolTx) -> Transfer {
    Transfer {
        txid: tx.txid,
        value_out: tx.value_out,
        to_self: None,
        moved: tx.value_out,
        fee: tx.fee,
        fee_rate: tx.fee_rate,
        vsize: tx.vsize,
        n_in: None,
        n_out: None,
        time: tx.time,
        height: None,
        block_hash: None,
    }
}

#[cfg(test)]
#[path = "transfers_tests.rs"]
mod tests;
