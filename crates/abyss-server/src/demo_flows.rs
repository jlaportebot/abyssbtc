//! Address flows of the demo explorer: a made-up history, attributed and summed by the same
//! code the engine uses, so every amount obeys the rules of `docs/API.md`.

use crate::demo::{BASE_TIME, BLOCK_SPACING, DEMO_LABELS, DEMO_TIP_HEIGHT};
use abyss_chain::flows::{allocate, assemble, FlowRow, TxFlow};
use abyss_core::api::{AddressFlows, ScanState, SpentState, TxDetail, TxInput, TxOutput, TxStatus};
use abyss_core::script::{address_of, classify, script_of, ScriptType};
use abyss_core::{ExplorerError, Txid, Wtxid};
use bitcoin::hashes::Hash;
use bitcoin::{ScriptBuf, WPubkeyHash};

/// Transactions in every demo history.
const DEMO_HISTORY: u32 = 140;
/// Distinct counterparties the demo history draws from.
const PEERS: u32 = 90;
/// One in this many counterparties is a labelled demo address.
const LABELLED_EVERY: u32 = 15;
/// Sats of the smallest amount moved.
const UNIT: u64 = 100_000;
const FEE: u64 = 1_500;

/// One side of a demo transaction: an address (or none) and a value.
type Coin = (Option<String>, u64);

/// Counterparty `n`; one in [`LABELLED_EVERY`] is one of the labelled demo addresses.
fn peer(n: u32) -> Option<String> {
    let n = n % PEERS;
    if n % LABELLED_EVERY == 0 {
        let (address, _, _) = DEMO_LABELS[(n / LABELLED_EVERY) as usize % DEMO_LABELS.len()];
        return Some(address.to_owned());
    }
    let mut hash = [0u8; 20];
    hash[..4].copy_from_slice(&n.to_le_bytes());
    hash[4] = 0xde;
    let script = ScriptBuf::new_p2wpkh(&WPubkeyHash::from_byte_array(hash));
    address_of(script.as_bytes())
}

fn script_type_of(address: Option<&str>) -> ScriptType {
    address
        .and_then(|a| script_of(a).ok())
        .map_or(ScriptType::Unknown, |s| classify(s.as_bytes()))
}

fn input((address, value): Coin) -> TxInput {
    TxInput {
        txid: Some(Txid::all_zeros()),
        vout: Some(0),
        value: Some(value),
        script_type: script_type_of(address.as_deref()),
        address,
        sequence: u32::MAX,
        is_coinbase: false,
        coinbase_hex: None,
        witness_items: 2,
    }
}

fn output(n: u32, (address, value): Coin) -> TxOutput {
    TxOutput {
        n,
        value,
        script_type: script_type_of(address.as_deref()),
        address,
        script_hex: None,
        spent: SpentState::Unknown,
        spent_height: None,
        spent_by: None,
    }
}

fn detail(inputs: Vec<Coin>, outputs: Vec<Coin>) -> TxDetail {
    TxDetail {
        txid: Txid::all_zeros(),
        wtxid: Wtxid::all_zeros(),
        version: 2,
        locktime: 0,
        size: 222,
        vsize: 141,
        weight: 561,
        fee: None,
        fee_rate: None,
        value_in: inputs.iter().map(|c| c.1).sum(),
        value_out: outputs.iter().map(|c| c.1).sum(),
        coinbase: false,
        rbf: false,
        status: TxStatus::mempool(0, false),
        inputs: inputs.into_iter().map(input).collect(),
        outputs: (0..).zip(outputs).map(|(n, c)| output(n, c)).collect(),
        mined_twice_at: None,
        mempool: None,
    }
}

/// Transaction `i` of the history, newest first. The kinds repeat: income from two owners,
/// payments with change, a payment to two others, a coinjoin, mined coins, an output without
/// an address and a payment to itself.
fn demo_tx(me: &str, i: u32) -> TxDetail {
    let own = |value| (Some(me.to_owned()), value);
    let other = |n: u32, value| (peer(n), value);
    let amount = UNIT * (1 + u64::from(i * 7 % 23));
    let group = i / 8 % 12;
    match i % 8 {
        0 | 4 => detail(
            vec![other(group * 2, amount * 2), other(group * 2 + 1, amount)],
            vec![own(amount * 2), other(group * 2, amount - FEE)],
        ),
        1 | 5 => detail(
            vec![own(amount * 3)],
            vec![other(30 + i % 57, amount), own(amount * 2 - FEE)],
        ),
        2 => detail(
            vec![own(amount * 4)],
            vec![
                other(40 + i % 11, amount * 3),
                other(60 + i % 29, amount - FEE),
            ],
        ),
        3 if i % 40 == 3 => demo_coinjoin(me, amount),
        3 if i % 40 == 11 => demo_coinbase(me, amount),
        3 => detail(vec![own(amount)], vec![own(amount - FEE)]),
        6 => detail(
            vec![own(amount * 2)],
            vec![(None, amount), own(amount - FEE)],
        ),
        _ => detail(vec![other(i, amount + FEE)], vec![own(amount)]),
    }
}

fn demo_coinjoin(me: &str, amount: u64) -> TxDetail {
    let inputs = vec![
        (Some(me.to_owned()), amount + FEE),
        (peer(70), amount + FEE),
        (peer(71), amount + FEE),
    ];
    let outputs = (72..75).map(|n| (peer(n), amount)).collect();
    detail(inputs, outputs)
}

fn demo_coinbase(me: &str, amount: u64) -> TxDetail {
    let mut tx = detail(vec![(None, 0)], vec![(Some(me.to_owned()), amount)]);
    tx.coinbase = true;
    tx.inputs[0].is_coinbase = true;
    tx.inputs[0].value = None;
    tx
}

/// The demo answer for `address`.
///
/// # Errors
/// [`ExplorerError::BadRequest`] for an invalid address.
pub(crate) fn demo_flows(address: &str, txs: u32, top: u32) -> Result<AddressFlows, ExplorerError> {
    let script = script_of(address).map_err(|e| ExplorerError::BadRequest(e.to_string()))?;
    let me = address_of(script.as_bytes())
        .ok_or_else(|| ExplorerError::BadRequest("the script has no address".into()))?;
    let limit = if txs == 0 {
        DEMO_HISTORY
    } else {
        DEMO_HISTORY.min(txs)
    };
    let flows: Vec<Option<TxFlow>> = (0..limit)
        .map(|i| allocate(&me, &demo_tx(&me, i)))
        .collect();
    let rows: Vec<FlowRow<'_>> = (0..)
        .zip(&flows)
        .map(|(i, flow): (u32, _)| FlowRow {
            time: Some(BASE_TIME + (DEMO_TIP_HEIGHT - i) * BLOCK_SPACING),
            flow: flow.as_ref(),
        })
        .collect();
    let scan = ScanState {
        complete: true,
        scanned_heights: DEMO_TIP_HEIGHT + 1,
        total_heights: DEMO_TIP_HEIGHT + 1,
        as_of_height: DEMO_TIP_HEIGHT,
    };
    Ok(assemble(address, &rows, scan, top as usize))
}
