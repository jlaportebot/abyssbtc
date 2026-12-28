//! The transactions behind the demo's address histories. Every history row has a transaction
//! that moves exactly its `delta`, with labelled and unlabelled counterparties one hop further,
//! so that the address page, the transaction page and the exposure analysis agree.

use super::{demo_block_hash, DemoExplorer, BASE_TIME, BLOCK_SPACING, DEMO_LABELS};
use abyss_core::api::{Outspend, SpentBy, SpentState, TxDetail, TxInput, TxOutput, TxStatus};
use abyss_core::script::{address_of, classify, script_of, ScriptType};
use abyss_core::Txid;
use std::str::FromStr;

/// Sats a history row receives.
const RECEIVED: u64 = 50_000;
/// Sats a history row spends.
const SPENT: u64 = 42_310;
const FEE: u64 = 2_310;
/// Of [`RECEIVED`] plus the fee, the part a labelled sender brings.
const FROM_LABEL: u64 = 30_000;
/// Of [`SPENT`] less the fee, the part a labelled receiver takes.
const TO_LABEL: u64 = 25_000;
/// One in this many history rows is a spend.
const SPEND_EVERY: u32 = 4;
/// Addresses remembered for their transactions; the list starts over when it is full.
const MAX_REMEMBERED: usize = 1_024;
/// First byte of a ledger txid: in the confirmed class of the demo's other txids.
const PREFIX: &str = "11";

/// Which transaction of a history row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Node {
    /// The row itself.
    Row,
    /// Funded the unlabelled input of a receiving row.
    Funder,
    /// Spends the unlabelled output of a spending row.
    Spender,
    /// Mined the coins of the row's first input.
    RowOrigin,
    /// Mined the coins of the funder's input.
    FunderOrigin,
}

/// A decoded ledger txid.
#[derive(Debug, Clone, Copy)]
pub(super) struct Entry {
    tag: u64,
    height: u32,
    node: Node,
}

/// FNV-1a of the address.
fn tag_of(address: &str) -> u64 {
    address.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn txid_of(tag: u64, height: u32, node: Node) -> Txid {
    let text = format!(
        "{PREFIX}{tag:016x}{height:08x}{:02x}{}",
        node as u8,
        "0".repeat(36)
    );
    Txid::from_str(&text).expect("64 hex digits")
}

fn decode(txid: &Txid) -> Option<Entry> {
    let text = txid.to_string();
    if !text.starts_with(PREFIX) || !text.ends_with(&"0".repeat(36)) {
        return None;
    }
    let node = match &text[26..28] {
        "00" => Node::Row,
        "01" => Node::Funder,
        "02" => Node::Spender,
        "03" => Node::RowOrigin,
        "04" => Node::FunderOrigin,
        _ => return None,
    };
    Some(Entry {
        tag: u64::from_str_radix(&text[2..18], 16).ok()?,
        height: u32::from_str_radix(&text[18..26], 16).ok()?,
        node,
    })
}

/// Whether the row at `height` spends (only when a later block can hold the next spend).
fn is_spend(height: u32, tip: u32) -> bool {
    height % SPEND_EVERY == 0 && height < tip
}

/// An unlabelled address made up for one row.
fn stranger(tag: u64, height: u32) -> String {
    let mut bytes = vec![0x00, 0x14];
    bytes.extend_from_slice(&tag.to_le_bytes());
    bytes.extend_from_slice(&height.to_le_bytes());
    bytes.extend_from_slice(&[0xde; 8]);
    address_of(&bytes).expect("a 20-byte witness program has an address")
}

/// A labelled demo address other than `me`.
fn labelled(seed: u32, me: &str) -> &'static str {
    let others: Vec<&'static str> = DEMO_LABELS
        .iter()
        .map(|(address, _, _)| *address)
        .filter(|address| *address != me)
        .collect();
    others[seed as usize % others.len()]
}

fn type_of(address: &str) -> ScriptType {
    script_of(address).map_or(ScriptType::Unknown, |s| classify(s.as_bytes()))
}

fn input(address: &str, value: u64, txid: Txid, vout: u32) -> TxInput {
    TxInput {
        txid: Some(txid),
        vout: Some(vout),
        value: Some(value),
        address: Some(address.to_owned()),
        script_type: type_of(address),
        sequence: 0xffff_fffd,
        is_coinbase: false,
        coinbase_hex: None,
        witness_items: 2,
    }
}

fn output(n: u32, address: &str, value: u64) -> TxOutput {
    TxOutput {
        n,
        value,
        address: Some(address.to_owned()),
        script_type: type_of(address),
        script_hex: None,
        spent: SpentState::Unspent,
        spent_height: None,
        spent_by: None,
    }
}

/// The address and value the mined coins of `origin` pay: exactly what the spender's input says.
fn origin_payment(entry: Entry, me: &str, tip: u32) -> (String, u64) {
    let height = entry.height;
    match entry.node {
        Node::FunderOrigin => {
            let value = RECEIVED + FEE - FROM_LABEL + FEE;
            (labelled(height + 1, me).to_owned(), value)
        }
        _ if is_spend(height, tip) => (me.to_owned(), SPENT),
        _ => (labelled(height, me).to_owned(), FROM_LABEL),
    }
}

/// The coinbase transaction of an origin node.
fn mined(entry: Entry, me: &str, tip: u32) -> (Vec<TxInput>, Vec<TxOutput>) {
    let (address, value) = origin_payment(entry, me, tip);
    let coinbase = TxInput {
        txid: None,
        vout: None,
        value: None,
        address: None,
        script_type: ScriptType::Unknown,
        sequence: u32::MAX,
        is_coinbase: true,
        coinbase_hex: Some("00".to_owned()),
        witness_items: 0,
    };
    let (spender, vin) = match entry.node {
        Node::FunderOrigin => (Node::Funder, 0),
        _ => (Node::Row, 0),
    };
    let mut paid = output(0, &address, value);
    paid.spent = SpentState::Spent;
    paid.spent_height = Some(
        Entry {
            node: spender,
            ..entry
        }
        .block(),
    );
    paid.spent_by = Some(SpentBy {
        txid: txid_of(entry.tag, entry.height, spender),
        vin,
    });
    (vec![coinbase], vec![paid])
}

/// The first input of a row or funder, spending its origin.
fn from_origin(entry: Entry, me: &str, tip: u32) -> TxInput {
    let node = match entry.node {
        Node::Funder => Node::FunderOrigin,
        _ => Node::RowOrigin,
    };
    let (address, value) = origin_payment(Entry { node, ..entry }, me, tip);
    input(&address, value, txid_of(entry.tag, entry.height, node), 0)
}

fn coins(entry: Entry, me: &str, tip: u32) -> (Vec<TxInput>, Vec<TxOutput>) {
    let Entry { tag, height, node } = entry;
    let other = stranger(tag, height);
    let row = txid_of(tag, height, Node::Row);
    match node {
        Node::Row if is_spend(height, tip) => {
            let mut change = output(1, &other, SPENT - FEE - TO_LABEL);
            change.spent = SpentState::Spent;
            change.spent_height = Some(height + 1);
            change.spent_by = Some(SpentBy {
                txid: txid_of(tag, height, Node::Spender),
                vin: 0,
            });
            let outputs = vec![output(0, labelled(height / 4, me), TO_LABEL), change];
            (vec![from_origin(entry, me, tip)], outputs)
        }
        Node::Row => {
            let funder = txid_of(tag, height, Node::Funder);
            let inputs = vec![
                from_origin(entry, me, tip),
                input(&other, RECEIVED + FEE - FROM_LABEL, funder, 0),
            ];
            (inputs, vec![output(0, me, RECEIVED)])
        }
        Node::Funder => {
            let mut funded = output(0, &other, RECEIVED + FEE - FROM_LABEL);
            funded.spent = SpentState::Spent;
            funded.spent_height = Some(height);
            funded.spent_by = Some(SpentBy { txid: row, vin: 1 });
            (vec![from_origin(entry, me, tip)], vec![funded])
        }
        Node::Spender => {
            let value = SPENT - FEE - TO_LABEL;
            let outputs = vec![output(0, labelled(height + 2, me), value - FEE)];
            (vec![input(&other, value, row, 1)], outputs)
        }
        Node::RowOrigin | Node::FunderOrigin => mined(entry, me, tip),
    }
}

impl Entry {
    /// The block holding the transaction.
    fn block(self) -> u32 {
        match self.node {
            Node::Row => self.height,
            Node::Funder => self.height.saturating_sub(1),
            Node::Spender => self.height + 1,
            Node::RowOrigin | Node::FunderOrigin => self.height.saturating_sub(2),
        }
    }
}

impl DemoExplorer {
    /// The history rows' txid and delta at `height`; remembers the address behind them.
    pub(super) fn ledger_row(&self, address: &str, height: u32) -> (Txid, i64) {
        let tag = tag_of(address);
        let mut remembered = self.ledger.write();
        if remembered.len() >= MAX_REMEMBERED {
            remembered.clear();
        }
        remembered.insert(tag, address.to_owned());
        let delta = if is_spend(height, self.tip_height()) {
            -(SPENT as i64)
        } else {
            RECEIVED as i64
        };
        (txid_of(tag, height, Node::Row), delta)
    }

    /// The ledger transaction `txid` names, with the address of its history.
    pub(super) fn ledger_entry(&self, txid: &Txid) -> Option<(Entry, String)> {
        let entry = decode(txid)?;
        let address = self.ledger.read().get(&entry.tag)?.clone();
        Some((entry, address))
    }

    pub(super) fn ledger_tx(&self, txid: Txid, entry: Entry, me: &str) -> TxDetail {
        let height = entry.block();
        let (inputs, outputs) = coins(entry, me, self.tip_height());
        let value_in: u64 = inputs.iter().filter_map(|i| i.value).sum();
        let value_out: u64 = outputs.iter().map(|o| o.value).sum();
        let time = BASE_TIME + height * BLOCK_SPACING;
        let coinbase = inputs.iter().any(|i| i.is_coinbase);
        TxDetail {
            status: TxStatus::confirmed(height, demo_block_hash(height), time),
            fee: (!coinbase).then(|| value_in - value_out),
            fee_rate: (!coinbase).then_some(16.38),
            value_in,
            value_out,
            coinbase,
            rbf: !coinbase,
            inputs,
            outputs,
            ..Self::tx_detail(txid, TxStatus::mempool(0, false))
        }
    }

    /// One element per output of the ledger transaction, matching its `spent` states.
    pub(super) fn ledger_outspends(&self, entry: Entry, me: &str) -> Vec<Outspend> {
        let (_, outputs) = coins(entry, me, self.tip_height());
        outputs
            .iter()
            .map(|o| Outspend {
                spent: o.spent == SpentState::Spent,
                height: o.spent_height,
                txid: o.spent_by.as_ref().map(|by| by.txid),
                vin: o.spent_by.as_ref().map(|by| by.vin),
                unspendable: false,
            })
            .collect()
    }

    /// Freshness follows the block, like the demo's block transactions.
    pub(super) fn ledger_freshness(&self, entry: Entry) -> abyss_core::Freshness {
        self.block_freshness(entry.block())
    }
}
