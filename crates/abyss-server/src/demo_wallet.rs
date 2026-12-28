//! The demo explorer's wallet: the account of the BIP84 test vector has a short history, every
//! other key is an unused wallet.

use crate::demo::{demo_block_hash, BASE_TIME, BLOCK_SPACING};
use crate::demo_balances::demo_balance_height;
use abyss_chain::wallet::{assemble, AddressEntry, History, WalletHead};
use abyss_core::api::{ScanState, Wallet, WalletChain};
use abyss_core::script::address_of;
use abyss_core::wallet::gap::GapScan;
use abyss_core::wallet::key::{Chain, ChainKey, WalletScript};
use abyss_core::wallet::query::{ScriptFrom, WalletQuery};
use abyss_core::{ExplorerError, Txid};
use bitcoin::hashes::Hash as _;

/// Fingerprint of the BIP84 test account key (`m/84'/0'/0'` of the "abandon … about" seed).
const DEMO_FINGERPRINT: &str = "fd13aac9";

/// `(chain, index, entries as (height, transaction number, funded, spent))`.
type DemoAddress = (Chain, u32, &'static [(u32, u8, u64, u64)]);

/// A receipt, a payment with change, and two more receipts; receive before change, by index.
const DEMO_HISTORY: [DemoAddress; 4] = [
    (
        Chain::Receive,
        0,
        &[(100, 1, 150_000, 0), (300, 2, 0, 150_000)],
    ),
    (Chain::Receive, 1, &[(500, 3, 2_000_000, 0)]),
    (Chain::Receive, 2, &[(997, 4, 40_000, 0)]),
    (Chain::Change, 0, &[(300, 2, 99_000, 0)]),
];

/// A demo transaction id: its first byte is low, so the demo shows it as long confirmed.
fn demo_txid(number: u8) -> Txid {
    let mut bytes = [0x5a; 32];
    bytes[31] = number;
    Txid::from_byte_array(bytes)
}

fn entries(listed: &[(u32, u8, u64, u64)]) -> Vec<AddressEntry> {
    let entry = |&(height, number, funded, spent): &(u32, u8, u64, u64)| AddressEntry {
        height,
        tx_pos: u32::from(number),
        txid: demo_txid(number),
        funded,
        spent,
    };
    listed.iter().map(entry).collect()
}

fn address_at(key: &ChainKey, script: WalletScript, index: u32) -> Result<String, ExplorerError> {
    key.script_pubkey(script, index)
        .and_then(|s| address_of(s.as_bytes()))
        .ok_or_else(|| ExplorerError::BadRequest("the key has no such child".into()))
}

/// The used addresses of the demo account, or none for any other key and script type.
fn used_by(query: &WalletQuery, script: WalletScript) -> &'static [DemoAddress] {
    let is_demo = query.key.fingerprint() == DEMO_FINGERPRINT && script == WalletScript::P2wpkh;
    if is_demo {
        &DEMO_HISTORY
    } else {
        &[]
    }
}

type ChainKeys = [ChainKey; 2];

fn chain_keys(query: &WalletQuery) -> Result<ChainKeys, ExplorerError> {
    let chain_key = |chain| {
        query
            .key
            .chain_key(chain)
            .map_err(|e| ExplorerError::BadRequest(e.to_string()))
    };
    Ok([chain_key(Chain::Receive)?, chain_key(Chain::Change)?])
}

/// The two chains as a discovery over `used` would leave them.
fn chains_of(
    query: &WalletQuery,
    keys: &ChainKeys,
    script: WalletScript,
    used: &[DemoAddress],
) -> Result<Vec<WalletChain>, ExplorerError> {
    let mut scan = GapScan::new(query.gap);
    scan.next_batch();
    scan.mark_used(used.iter().map(|&(chain, index, _)| (chain, index)));
    // The rest of what a real discovery would look at.
    while !scan.next_batch().is_empty() {}
    Chain::BOTH
        .into_iter()
        .map(|chain| {
            let progress = scan.chain(chain);
            Ok(WalletChain {
                chain,
                used: progress.used,
                last_used: progress.last_used,
                scanned: progress.scanned,
                next_unused: progress.next_unused(),
                next_address: address_at(&keys[chain as usize], script, progress.next_unused())?,
            })
        })
        .collect()
}

/// The history of each used address, read as of `tip`.
fn histories_of<'a>(
    keys: &ChainKeys,
    script: WalletScript,
    used: &[DemoAddress],
    entries: &'a [Vec<AddressEntry>],
    tip: u32,
) -> Result<Vec<History<'a>>, ExplorerError> {
    let pairs = used.iter().zip(entries);
    pairs
        .map(|(&(chain, index, _), entries)| {
            let heights = u32::try_from(entries.len()).unwrap_or(u32::MAX);
            Ok(History {
                chain,
                index,
                address: address_at(&keys[chain as usize], script, index)?,
                pending: false,
                scan: ScanState {
                    complete: true,
                    scanned_heights: heights,
                    total_heights: heights,
                    as_of_height: tip,
                },
                entries,
            })
        })
        .collect()
}

pub(crate) fn demo_wallet(query: &WalletQuery, tip: u32) -> Result<Wallet, ExplorerError> {
    let height = demo_balance_height(query.at, tip)?;
    let (script, script_from) = query
        .script
        .unwrap_or((WalletScript::P2wpkh, ScriptFrom::History));
    let used = used_by(query, script);
    let keys = chain_keys(query)?;
    let chains = chains_of(query, &keys, script, used)?;
    let entries: Vec<_> = used.iter().map(|&(_, _, listed)| entries(listed)).collect();
    let histories = histories_of(&keys, script, used, &entries, tip)?;
    let head = WalletHead {
        script,
        script_from,
        other_scripts: Vec::new(),
        fingerprint: query.key.fingerprint(),
        depth: query.key.depth(),
        gap: query.gap,
        height,
        hash: demo_block_hash(height),
        time: BASE_TIME + height * BLOCK_SPACING,
        tip,
    };
    Ok(assemble(head, chains, &histories, |h| {
        BASE_TIME + h * BLOCK_SPACING
    }))
}
