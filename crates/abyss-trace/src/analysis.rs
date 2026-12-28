//! Transaction analysis for `GET /api/tx/:txid/analysis`.
//!
//! Pure Rust: computes a [`TxAnalysis`] from a [`TxDetail`] alone, reusing the
//! trace's coinjoin and change rules so a transaction gets the same verdict on
//! its page and in a trace.

use crate::heuristics::{
    detect_change_with_reason, inputs_resolved, is_coinjoin, is_exchange_like,
};
use abyss_core::api::{
    ChangeGuess, CoinjoinInfo, LocktimeKind, TxAnalysis, TxDetail, TxKind, TxOutput, TxSignal,
    TypeCount,
};
use abyss_core::script::ScriptType;

/// OP_RETURN is not a "payable" output.
fn is_payable(output: &TxOutput) -> bool {
    output.script_type != ScriptType::OpReturn
}

/// A height locktime at most this many blocks below the reference height signals
/// anti-fee-sniping (wallets set it against fee sniping).
const ANTI_FEE_SNIPI_WINDOW: u32 = 2_016;
/// A payable output below this many sats is dust.
const DUST_SATS: u64 = 546;
/// An input's sequence below this signals opt-in RBF (BIP 125).
const RBF_SEQUENCE: u32 = 0xfffffffe;
/// Below this, `nLockTime` is a block height; at or above it, a unix time.
const LOCKTIME_TIME_THRESHOLD: u32 = 500_000_000;

/// Analyse a transaction. `reference_height` is its confirmation height, or the
/// tip height + 1 for a mempool transaction (used by the anti-fee-sniping signal).
pub fn analyze(tx: &TxDetail, reference_height: u32) -> TxAnalysis {
    let kind = classify_kind(tx);
    let change = change_guess(tx);
    let coinjoin = if kind == TxKind::Coinjoin {
        coinjoin_info(tx)
    } else {
        None
    };
    let signals = compute_signals(tx, reference_height);
    let locktime_kind = locktime_kind(tx.locktime);
    let witness_discount_vbytes = tx.size.saturating_sub(tx.vsize);
    let taproot_keypath_inputs = taproot_keypath_count(tx);
    let input_types = type_counts(&tx.inputs, |input| input.script_type);
    let output_types = type_counts(&tx.outputs, |output| output.script_type);

    TxAnalysis {
        kind,
        change,
        coinjoin,
        signals,
        locktime_kind,
        witness_discount_vbytes,
        taproot_keypath_inputs,
        input_types,
        output_types,
    }
}

/// Shape of the transaction, decided in this order: coinbase, coinjoin,
/// consolidation, self transfer, batch, payment.
fn classify_kind(tx: &TxDetail) -> TxKind {
    if tx.coinbase {
        return TxKind::Coinbase;
    }
    if is_coinjoin(tx) {
        return TxKind::Coinjoin;
    }
    let payable_count = tx.outputs.iter().filter(|o| is_payable(o)).count();
    if tx.inputs.len() >= 3 && payable_count == 1 {
        return TxKind::Consolidation;
    }
    if payable_count >= 1
        && inputs_resolved(tx)
        && tx.outputs.iter().filter(|o| is_payable(o)).all(|output| {
            output.address.as_deref().is_some_and(|address| {
                tx.inputs
                    .iter()
                    .any(|input| input.address.as_deref() == Some(address))
            })
        })
    {
        return TxKind::SelfTransfer;
    }
    if payable_count >= 5 {
        return TxKind::Batch;
    }
    TxKind::Payment
}

/// The output Abyss believes returns change to the sender (`None` for coinbase
/// and coinjoin kinds, and when no rule singles one out).
fn change_guess(tx: &TxDetail) -> Option<ChangeGuess> {
    if tx.coinbase {
        return None;
    }
    let (index, reason) = detect_change_with_reason(tx)?;
    Some(ChangeGuess {
        vout: index,
        reason,
    })
}

/// Facts about a coinjoin's equal outputs: the most frequent value of at least
/// 10 000 sats (ties: the larger value) and its count.
fn coinjoin_info(tx: &TxDetail) -> Option<CoinjoinInfo> {
    let mut counts: std::collections::HashMap<u64, usize> = std::collections::HashMap::new();
    for output in &tx.outputs {
        if output.value >= crate::heuristics::COINJOIN_MIN_DENOMINATION {
            *counts.entry(output.value).or_default() += 1;
        }
    }
    let mut best: Option<(u64, usize)> = None;
    for (value, &count) in &counts {
        match best {
            None => best = Some((*value, count)),
            Some((_, best_count)) if count > best_count => best = Some((*value, count)),
            Some((best_value, best_count)) if count == best_count && *value > best_value => {
                best = Some((*value, count));
            }
            _ => {}
        }
    }
    best.map(|(denomination, equal_outputs)| CoinjoinInfo {
        equal_outputs: equal_outputs as u32,
        denomination,
    })
}

/// Privacy-relevant signals, in `TxSignal` declaration order.
fn compute_signals(tx: &TxDetail, reference_height: u32) -> Vec<TxSignal> {
    let mut signals = Vec::new();
    let payable: Vec<&TxOutput> = tx.outputs.iter().filter(|o| is_payable(o)).collect();

    maybe_push_address_reuse(&mut signals, tx, &payable);
    maybe_push_round_payment(&mut signals, &payable);
    maybe_push_uih1_uih2(&mut signals, tx, &payable);
    maybe_push_mixed_input_types(&mut signals, tx);
    maybe_push_rbf_signaled(&mut signals, tx);
    maybe_push_anti_fee_sniping(&mut signals, tx.locktime, reference_height);
    maybe_push_dust_output(&mut signals, &payable);
    maybe_push_op_return(&mut signals, tx);
    maybe_push_exchange_like(&mut signals, tx);

    signals
}

fn maybe_push_address_reuse(signals: &mut Vec<TxSignal>, tx: &TxDetail, payable: &[&TxOutput]) {
    if inputs_resolved(tx)
        && payable.iter().any(|output| {
            output.address.as_deref().is_some_and(|address| {
                tx.inputs
                    .iter()
                    .any(|input| input.address.as_deref() == Some(address))
            })
        })
    {
        signals.push(TxSignal::AddressReuse);
    }
}

fn maybe_push_round_payment(signals: &mut Vec<TxSignal>, payable: &[&TxOutput]) {
    let round_count = payable
        .iter()
        .filter(|o| o.value % crate::heuristics::ROUND_VALUE_SATS == 0)
        .count();
    if round_count > 0 && round_count < payable.len() {
        signals.push(TxSignal::RoundPayment);
    }
}

fn maybe_push_uih1_uih2(signals: &mut Vec<TxSignal>, tx: &TxDetail, payable: &[&TxOutput]) {
    if !inputs_resolved(tx) || tx.inputs.len() < 2 || payable.len() < 2 {
        return;
    }
    let input_values: Vec<u64> = tx.inputs.iter().filter_map(|i| i.value).collect();
    let output_values: Vec<u64> = payable.iter().map(|o| o.value).collect();
    if let (Some(min_input), Some(max_output)) =
        (input_values.iter().min(), output_values.iter().max())
    {
        if max_output < min_input {
            signals.push(TxSignal::Uih1);
        }
    }
    if let (Some(max_input), Some(min_output)) =
        (input_values.iter().max(), output_values.iter().min())
    {
        if min_output < max_input {
            signals.push(TxSignal::Uih2);
        }
    }
}

fn maybe_push_mixed_input_types(signals: &mut Vec<TxSignal>, tx: &TxDetail) {
    let input_types: Vec<ScriptType> = tx.inputs.iter().map(|i| i.script_type).collect();
    if input_types.windows(2).any(|w| w[0] != w[1]) {
        signals.push(TxSignal::MixedInputTypes);
    }
}

fn maybe_push_rbf_signaled(signals: &mut Vec<TxSignal>, tx: &TxDetail) {
    if tx.inputs.iter().any(|input| input.sequence < RBF_SEQUENCE) {
        signals.push(TxSignal::RbfSignaled);
    }
}

fn maybe_push_anti_fee_sniping(signals: &mut Vec<TxSignal>, locktime: u32, reference_height: u32) {
    if is_height_locktime_below_window(locktime, reference_height) {
        signals.push(TxSignal::AntiFeeSniping);
    }
}

fn maybe_push_dust_output(signals: &mut Vec<TxSignal>, payable: &[&TxOutput]) {
    if payable.iter().any(|o| o.value < DUST_SATS) {
        signals.push(TxSignal::DustOutput);
    }
}

fn maybe_push_op_return(signals: &mut Vec<TxSignal>, tx: &TxDetail) {
    if tx
        .outputs
        .iter()
        .any(|o| o.script_type == ScriptType::OpReturn)
    {
        signals.push(TxSignal::OpReturn);
    }
}

fn maybe_push_exchange_like(signals: &mut Vec<TxSignal>, tx: &TxDetail) {
    if is_exchange_like(tx) {
        signals.push(TxSignal::ExchangeLike);
    }
}

/// Whether a height locktime falls within `ANTI_FEE_SNIPI_WINDOW` blocks below
/// `reference_height`. Time locktimes and locktimes at/above the reference never signal.
fn is_height_locktime_below_window(locktime: u32, reference_height: u32) -> bool {
    if locktime == 0 || locktime >= LOCKTIME_TIME_THRESHOLD {
        return false;
    }
    locktime >= reference_height.saturating_sub(ANTI_FEE_SNIPI_WINDOW)
        && locktime < reference_height
}

/// How `nLockTime` is used.
fn locktime_kind(locktime: u32) -> LocktimeKind {
    if locktime == 0 {
        return LocktimeKind::None;
    }
    if locktime < LOCKTIME_TIME_THRESHOLD {
        return LocktimeKind::Height;
    }
    LocktimeKind::Time
}

/// P2TR inputs spent with exactly one witness item (key path).
fn taproot_keypath_count(tx: &TxDetail) -> u32 {
    let mut count = 0u32;
    for input in &tx.inputs {
        if input.script_type == ScriptType::P2tr && input.witness_items == 1 {
            count += 1;
        }
    }
    count
}

/// All script types in declaration order (used for tie-breaking).
const SCRIPT_TYPES: [ScriptType; 10] = [
    ScriptType::P2pk,
    ScriptType::P2pkh,
    ScriptType::P2sh,
    ScriptType::P2wpkh,
    ScriptType::P2wsh,
    ScriptType::P2tr,
    ScriptType::P2a,
    ScriptType::OpReturn,
    ScriptType::Multisig,
    ScriptType::Unknown,
];

/// Count of items of one script type, most frequent first (ties in `ScriptType`
/// declaration order).
fn type_counts<T>(items: &[T], kind_of: impl Fn(&T) -> ScriptType) -> Vec<TypeCount> {
    let mut counts: [u32; 10] = [0; 10];
    for item in items {
        let kind = kind_of(item);
        let index = SCRIPT_TYPES
            .iter()
            .position(|&t| t == kind)
            .expect("script type in the declared list");
        counts[index] += 1;
    }
    let mut order: Vec<usize> = (0..10).collect();
    order.sort_by(|&a, &b| counts[b].cmp(&counts[a]).then(a.cmp(&b)));
    order
        .into_iter()
        .filter(|&index| counts[index] > 0)
        .map(|index| TypeCount {
            script_type: SCRIPT_TYPES[index],
            count: counts[index],
        })
        .collect()
}
