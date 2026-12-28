//! Building API transactions from raw bytes plus resolved prevouts.

use abyss_core::api::{SpentBy, SpentState, TxDetail, TxInput, TxOutput, TxStatus};
use abyss_core::fee::{fee_rate, signals_rbf};
use abyss_core::parse::{parse_tx, TxView};
use abyss_core::script::{address_of, classify, ScriptType};
use abyss_core::ExplorerError;
use abyss_store::{Confirmation, Prevout, TxRecord};

/// A transaction with everything the engine knows about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxData {
    /// Consensus-serialized transaction.
    pub raw: Vec<u8>,
    /// One prevout per input; `None` for coinbase or when unresolved.
    pub prevouts: Option<Vec<Prevout>>,
    /// Where it confirmed.
    pub confirmation: Option<Confirmation>,
    /// First-seen time for mempool transactions.
    pub first_seen: Option<u32>,
}

impl TxData {
    /// Approximate heap size, used as the cache weight.
    #[must_use]
    pub fn weight_bytes(&self) -> u32 {
        let prevouts = self
            .prevouts
            .as_ref()
            .map_or(0, |p| p.iter().map(|p| p.script_pubkey.len() + 32).sum());
        u32::try_from(self.raw.len() + prevouts + 64).unwrap_or(u32::MAX)
    }

    /// The store form (confirmed transactions only).
    #[must_use]
    pub fn to_record(&self) -> TxRecord {
        TxRecord {
            raw: self.raw.clone(),
            prevouts: self.prevouts.clone(),
            confirmation: self.confirmation,
        }
    }

    /// From the store form.
    #[must_use]
    pub fn from_record(record: TxRecord) -> Self {
        Self {
            raw: record.raw,
            prevouts: record.prevouts,
            confirmation: record.confirmation,
            first_seen: None,
        }
    }

    /// Parse the raw bytes.
    ///
    /// # Errors
    /// [`ExplorerError::Upstream`] when the stored or fetched bytes are not a transaction.
    pub fn view(&self) -> Result<TxView<'_>, ExplorerError> {
        parse_tx(&self.raw)
            .map_err(|e| ExplorerError::Upstream(format!("invalid transaction bytes: {e}")))
    }
}

/// What is known of one output's spend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputSpend {
    /// Spend state.
    pub state: SpentState,
    /// Spending block height, when known.
    pub height: Option<u32>,
    /// The spending input, when resolved.
    pub by: Option<SpentBy>,
}

impl OutputSpend {
    /// Nothing known.
    pub const UNKNOWN: Self = Self {
        state: SpentState::Unknown,
        height: None,
        by: None,
    };
    /// Known unspent.
    pub const UNSPENT: Self = Self {
        state: SpentState::Unspent,
        height: None,
        by: None,
    };
}

/// True when a script can never be spent (so its spend state is final).
#[must_use]
pub fn is_unspendable(script: &[u8]) -> bool {
    classify(script) == ScriptType::OpReturn
}

fn build_input(
    data: &TxData,
    tx: &TxView<'_>,
    index: usize,
    input: &abyss_core::parse::InputView<'_>,
) -> TxInput {
    let prevout = data.prevouts.as_ref().and_then(|p| p.get(index));
    let spk = prevout.map(|p| p.script_pubkey.as_slice());
    let outpoint = input.prevout();
    let coinbase = tx.is_coinbase();
    TxInput {
        txid: (!coinbase).then_some(outpoint.txid),
        vout: (!coinbase).then_some(outpoint.vout),
        value: prevout.map(|p| p.value),
        address: spk.and_then(address_of),
        script_type: spk.map_or(ScriptType::Unknown, classify),
        sequence: input.sequence(),
        is_coinbase: coinbase,
        coinbase_hex: coinbase.then(|| hex::encode(input.script_sig())),
        witness_items: input.witness_items(),
    }
}

fn build_output(
    n: u32,
    output: &abyss_core::parse::OutputView<'_>,
    spend: OutputSpend,
) -> TxOutput {
    let spk = output.script_pubkey();
    let address = address_of(spk);
    TxOutput {
        n,
        value: output.value(),
        script_hex: address.is_none().then(|| hex::encode(spk)),
        address,
        script_type: classify(spk),
        spent: spend.state,
        spent_height: spend.height,
        spent_by: spend.by,
    }
}

/// Total fee when every prevout is known (never for coinbase).
fn fee_of(data: &TxData, tx: &TxView<'_>) -> Option<u64> {
    if tx.is_coinbase() {
        return None;
    }
    let prevouts = data
        .prevouts
        .as_ref()
        .filter(|p| p.len() == tx.input_count() as usize)?;
    let value_in: u64 = prevouts.iter().map(|p| p.value).sum();
    value_in.checked_sub(tx.value_out())
}

/// Build the API object. `spends` must have one element per output.
///
/// # Errors
/// [`ExplorerError::Upstream`] when the raw bytes do not parse.
pub fn build_tx_detail(
    data: &TxData,
    status: TxStatus,
    spends: &[OutputSpend],
) -> Result<TxDetail, ExplorerError> {
    let tx = data.view()?;
    let fee = fee_of(data, &tx);
    let vsize = tx.vsize();
    let inputs: Vec<TxInput> = tx
        .inputs()
        .enumerate()
        .map(|(i, input)| build_input(data, &tx, i, &input))
        .collect();
    let outputs: Vec<TxOutput> = (0u32..)
        .zip(tx.outputs())
        .map(|(n, output)| {
            build_output(
                n,
                &output,
                spends
                    .get(n as usize)
                    .copied()
                    .unwrap_or(OutputSpend::UNKNOWN),
            )
        })
        .collect();
    Ok(TxDetail {
        txid: tx.txid(),
        wtxid: tx.wtxid(),
        version: tx.version(),
        locktime: tx.locktime(),
        size: u32::try_from(tx.size()).unwrap_or(u32::MAX),
        vsize: u32::try_from(vsize).unwrap_or(u32::MAX),
        weight: u32::try_from(tx.weight()).unwrap_or(u32::MAX),
        fee,
        fee_rate: fee.map(|f| fee_rate(f, vsize)),
        value_in: inputs.iter().filter_map(|i| i.value).sum(),
        value_out: tx.value_out(),
        coinbase: tx.is_coinbase(),
        rbf: signals_rbf(&tx),
        status,
        inputs,
        outputs,
        mined_twice_at: None,
        mempool: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::fixture;

    fn pizza() -> TxData {
        let text = String::from_utf8(fixture("pizza.hex")).expect("utf8");
        TxData {
            raw: hex::decode(text.trim()).expect("hex"),
            prevouts: None,
            confirmation: Some(Confirmation {
                height: 57_043,
                tx_pos: 1,
            }),
            first_seen: None,
        }
    }

    fn prevouts_for(data: &TxData, each: u64) -> Vec<Prevout> {
        let n = data.view().expect("view").input_count();
        let spk = hex::decode("76a914000000000000000000000000000000000000000088ac").expect("hex");
        (0..n)
            .map(|_| Prevout {
                value: each,
                script_pubkey: spk.clone(),
            })
            .collect()
    }

    #[test]
    fn unresolved_prevouts_omit_fee_and_values() {
        let data = pizza();
        let detail = build_tx_detail(&data, TxStatus::mempool(1, false), &[]).expect("build");
        assert_eq!(detail.inputs.len(), 131);
        assert_eq!(detail.fee, None);
        assert_eq!(detail.value_in, 0);
        assert_eq!(
            detail.txid.to_string(),
            "a1075db55d416d3ca199f55b6084e2115b9345e16c5cf302fc80e9d5fbf5d48d"
        );
    }

    #[test]
    fn fee_is_inputs_minus_outputs() {
        let mut data = pizza();
        let value_out = data.view().expect("view").value_out();
        let each = (value_out + 99_000_000).div_ceil(131);
        data.prevouts = Some(prevouts_for(&data, each));
        let detail = build_tx_detail(&data, TxStatus::mempool(1, false), &[]).expect("build");
        let value_in = each * 131;
        assert_eq!(detail.value_in, value_in);
        assert_eq!(detail.fee, Some(value_in - value_out));
        assert!(detail.fee_rate.expect("rate") > 0.0);
    }

    #[test]
    fn output_addresses_and_spend_states_are_filled() {
        let raw = fixture("recent.bin");
        let block = abyss_core::parse_block(&raw).expect("block");
        let (_, tx) = block
            .txs()
            .find(|(_, tx)| !tx.is_coinbase() && tx.outputs().count() >= 2)
            .expect("multi-output tx");
        let data = TxData {
            raw: tx.as_bytes().to_vec(),
            prevouts: None,
            confirmation: None,
            first_seen: None,
        };
        let spends = [
            OutputSpend::UNSPENT,
            OutputSpend {
                state: SpentState::Spent,
                height: Some(9),
                by: None,
            },
        ];
        let detail = build_tx_detail(&data, TxStatus::mempool(1, false), &spends).expect("build");
        assert_eq!(detail.outputs[0].spent, SpentState::Unspent);
        assert_eq!(detail.outputs[1].spent, SpentState::Spent);
        assert_eq!(detail.outputs[1].spent_height, Some(9));
        assert!(detail
            .outputs
            .iter()
            .all(|o| o.address.is_some() == o.script_hex.is_none()));
    }

    #[test]
    fn coinbase_has_no_fee_and_exposes_its_script() {
        let raw = fixture("block_57043.bin");
        let block = abyss_core::parse_block(&raw).expect("block");
        let cb = block.tx(0).expect("coinbase");
        let data = TxData {
            raw: cb.as_bytes().to_vec(),
            prevouts: None,
            confirmation: None,
            first_seen: None,
        };
        let detail = build_tx_detail(&data, TxStatus::mempool(1, false), &[]).expect("build");
        assert!(detail.coinbase && detail.fee.is_none());
        assert!(detail.inputs[0].is_coinbase && detail.inputs[0].coinbase_hex.is_some());
        assert_eq!(detail.inputs[0].txid, None);
    }

    #[test]
    fn garbage_bytes_are_an_upstream_error() {
        let data = TxData {
            raw: vec![1, 2, 3],
            prevouts: None,
            confirmation: None,
            first_seen: None,
        };
        assert!(matches!(
            build_tx_detail(&data, TxStatus::mempool(1, false), &[]),
            Err(ExplorerError::Upstream(_))
        ));
    }

    #[test]
    fn op_return_is_unspendable() {
        assert!(is_unspendable(&[0x6a, 0x01, 0x00]));
        assert!(!is_unspendable(&[0x00, 0x14]));
    }
}
