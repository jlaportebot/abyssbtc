//! Hand-written transactions for the flow tests: `(address, value)` pairs, `""` = no address.

use abyss_core::api::{SpentState, TxDetail, TxInput, TxOutput, TxStatus};
use abyss_core::script::ScriptType;
use abyss_core::{Txid, Wtxid};
use bitcoin::hashes::Hash;

fn named(address: &str) -> Option<String> {
    (!address.is_empty()).then(|| address.to_owned())
}

fn input(address: &str, value: u64) -> TxInput {
    TxInput {
        txid: Some(Txid::all_zeros()),
        vout: Some(0),
        value: Some(value),
        address: named(address),
        script_type: ScriptType::P2wpkh,
        sequence: u32::MAX,
        is_coinbase: false,
        coinbase_hex: None,
        witness_items: 2,
    }
}

fn output(n: usize, address: &str, value: u64) -> TxOutput {
    TxOutput {
        n: n as u32,
        value,
        address: named(address),
        script_type: ScriptType::P2wpkh,
        script_hex: None,
        spent: SpentState::Unknown,
        spent_height: None,
        spent_by: None,
    }
}

pub(crate) fn tx(inputs: &[(&str, u64)], outputs: &[(&str, u64)]) -> TxDetail {
    TxDetail {
        txid: Txid::all_zeros(),
        wtxid: Wtxid::all_zeros(),
        version: 2,
        locktime: 0,
        size: 200,
        vsize: 140,
        weight: 560,
        fee: None,
        fee_rate: None,
        value_in: inputs.iter().map(|i| i.1).sum(),
        value_out: outputs.iter().map(|o| o.1).sum(),
        coinbase: false,
        rbf: false,
        status: TxStatus::mempool(0, false),
        inputs: inputs.iter().map(|(a, v)| input(a, *v)).collect(),
        outputs: (0..)
            .zip(outputs)
            .map(|(n, (a, v))| output(n, a, *v))
            .collect(),
        mined_twice_at: None,
        mempool: None,
    }
}

pub(crate) fn coinbase_tx(outputs: &[(&str, u64)]) -> TxDetail {
    let mut tx = tx(&[("", 0)], outputs);
    tx.coinbase = true;
    tx.inputs[0].is_coinbase = true;
    tx.inputs[0].value = None;
    tx
}
