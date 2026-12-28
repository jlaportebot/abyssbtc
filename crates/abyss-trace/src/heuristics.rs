//! Pure transaction heuristics: coinjoin, exchange-like and change detection.

use abyss_core::api::{ChangeReason, TxDetail, TxOutput};
use abyss_core::script::ScriptType;
use rustc_hash::FxHashMap;

/// Outputs below this are too small to count as a coinjoin denomination.
pub(crate) const COINJOIN_MIN_DENOMINATION: u64 = 10_000;
/// Equal-valued outputs needed to call a transaction a coinjoin.
const COINJOIN_MIN_EQUAL_OUTPUTS: usize = 3;
/// More inputs or outputs than this looks like an exchange, batch payout or consolidation.
const EXCHANGE_FAN_LIMIT: usize = 100;
/// Outputs that are a multiple of this are "round".
pub(crate) const ROUND_VALUE_SATS: u64 = 100_000;

/// Some output value (at least 10 000 sats) occurs 3+ times and inputs are at least as many.
pub(crate) fn is_coinjoin(tx: &TxDetail) -> bool {
    let mut counts: FxHashMap<u64, usize> = FxHashMap::default();
    for output in &tx.outputs {
        if output.value >= COINJOIN_MIN_DENOMINATION {
            *counts.entry(output.value).or_default() += 1;
        }
    }
    counts
        .values()
        .any(|&count| count >= COINJOIN_MIN_EQUAL_OUTPUTS && tx.inputs.len() >= count)
}

/// Very high fan-in or fan-out.
pub(crate) fn is_exchange_like(tx: &TxDetail) -> bool {
    tx.inputs.len() > EXCHANGE_FAN_LIMIT || tx.outputs.len() > EXCHANGE_FAN_LIMIT
}

/// The output index detected as change, if the heuristics single one out.
pub(crate) fn detect_change(tx: &TxDetail) -> Option<u32> {
    detect_change_with_reason(tx).map(|(index, _)| index)
}

/// The output index detected as change and the rule that picked it.
pub(crate) fn detect_change_with_reason(tx: &TxDetail) -> Option<(u32, ChangeReason)> {
    if tx.outputs.len() < 2 || !inputs_resolved(tx) {
        return None;
    }
    same_address(tx)
        .map(|index| (index, ChangeReason::AddressReuse))
        .or_else(|| same_script_type(tx).map(|index| (index, ChangeReason::ScriptType)))
        .or_else(|| only_non_round(tx).map(|index| (index, ChangeReason::RoundAmount)))
}

pub(crate) fn inputs_resolved(tx: &TxDetail) -> bool {
    !tx.coinbase
        && !tx.inputs.is_empty()
        && tx
            .inputs
            .iter()
            .all(|input| !input.is_coinbase && input.value.is_some())
}

/// The single index among `candidates`, or `None` for zero or several.
fn exactly_one(mut candidates: impl Iterator<Item = u32>) -> Option<u32> {
    let first = candidates.next()?;
    candidates.next().is_none().then_some(first)
}

fn is_payable(output: &TxOutput) -> bool {
    output.script_type != ScriptType::OpReturn
}

fn same_address(tx: &TxDetail) -> Option<u32> {
    exactly_one(
        tx.outputs
            .iter()
            .filter(|output| is_payable(output))
            .filter(|output| {
                output.address.as_deref().is_some_and(|address| {
                    tx.inputs
                        .iter()
                        .any(|input| input.address.as_deref() == Some(address))
                })
            })
            .map(|output| output.n),
    )
}

fn same_script_type(tx: &TxDetail) -> Option<u32> {
    let shared = tx.inputs.first()?.script_type;
    if tx.inputs.iter().any(|input| input.script_type != shared) {
        return None;
    }
    exactly_one(
        tx.outputs
            .iter()
            .filter(|output| output.script_type == shared)
            .map(|output| output.n),
    )
}

fn only_non_round(tx: &TxDetail) -> Option<u32> {
    let is_round = |output: &TxOutput| output.value % ROUND_VALUE_SATS == 0;
    if !tx.outputs.iter().filter(|o| is_payable(o)).any(is_round) {
        return None;
    }
    exactly_one(
        tx.outputs
            .iter()
            .filter(|output| is_payable(output) && !is_round(output))
            .map(|output| output.n),
    )
}
