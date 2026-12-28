//! Fees and prevouts of a block from its raw bytes and the outputs it spent, as the node's REST
//! interface lists them: by position only, so every count is checked against the block.

use crate::sources::ResolvedTx;
use abyss_core::parse::TxView;
use abyss_core::{parse_block, ExplorerError};
use abyss_store::Prevout;

/// What the block at `height` says about each transaction, given what each one spent. The
/// creating heights of the spent outputs are not known, so `prevout_heights` stays empty.
///
/// # Errors
/// [`ExplorerError::Upstream`] when `spent` does not fit the block, or a fee would be negative.
pub(crate) fn resolved_from_spent(
    raw: &[u8],
    height: u32,
    spent: Vec<Vec<Prevout>>,
) -> Result<Vec<ResolvedTx>, ExplorerError> {
    let upstream = |m: String| ExplorerError::Upstream(format!("block at {height}: {m}"));
    let block = parse_block(raw).map_err(|e| upstream(e.to_string()))?;
    if spent.len() != block.tx_count() as usize {
        return Err(upstream(format!(
            "spent outputs of {} transactions, raw block {}",
            spent.len(),
            block.tx_count()
        )));
    }
    block
        .txs()
        .zip(spent)
        .map(|((_, tx), coins)| resolved_tx(&tx, coins).map_err(upstream))
        .collect()
}

fn resolved_tx(tx: &TxView<'_>, coins: Vec<Prevout>) -> Result<ResolvedTx, String> {
    let txid = tx.txid();
    let expected = if tx.is_coinbase() {
        0
    } else {
        tx.input_count() as usize
    };
    if coins.len() != expected {
        let kind = if tx.is_coinbase() { "coinbase " } else { "" };
        return Err(format!(
            "{kind}{txid}: {} spent outputs for {expected} inputs",
            coins.len()
        ));
    }
    if tx.is_coinbase() {
        return Ok(ResolvedTx {
            txid,
            fee: None,
            prevouts: None,
            prevout_heights: Vec::new(),
        });
    }
    let fee = coins
        .iter()
        .try_fold(0_u64, |sum, coin| sum.checked_add(coin.value))
        .and_then(|spent| spent.checked_sub(tx.value_out()))
        .ok_or_else(|| format!("{txid}: the fee would be negative"))?;
    Ok(ResolvedTx {
        txid,
        fee: Some(fee),
        prevouts: Some(coins),
        prevout_heights: Vec::new(),
    })
}
