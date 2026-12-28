//! Where each projected transaction stands, looked up by txid.
//!
//! The snapshot's packs already hold every picked transaction with its package rate. This adds
//! one sorted array over them, [`ENTRY_BYTES`] per transaction, built when the first lookup
//! asks for it: a snapshot nobody asks costs nothing.

use abyss_core::api::TxPack;
use abyss_core::Txid;
use std::sync::{Arc, OnceLock};

/// Bits of [`Spot::place`] that hold the position within the block; the rest hold the block.
const POSITION_BITS: u32 = 28;
const POSITION_MASK: u32 = (1 << POSITION_BITS) - 1;
/// Bytes of the lookup per transaction.
const ENTRY_BYTES: usize = 16;
const _: () = assert!(std::mem::size_of::<Spot>() == ENTRY_BYTES);

/// One transaction of the lookup.
#[derive(Debug, Clone, Copy)]
struct Spot {
    /// The first bytes of the txid; the pack tells apart the rare equals.
    key: u64,
    vsize_ahead: u32,
    /// Block index above [`POSITION_BITS`], position in the block below.
    place: u32,
}

/// A transaction's place in the projection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    /// 0-based projected block.
    pub block: u32,
    /// Rate of the package that pulls it in, sat/vB.
    pub rate: f32,
    /// Virtual size picked before it.
    pub vsize_ahead: u64,
}

/// The lookup over the packs of one snapshot.
#[derive(Debug, Clone, Default)]
pub(crate) struct Positions(OnceLock<Box<[Spot]>>);

fn key_of(txid: &Txid) -> u64 {
    let bytes: &[u8] = txid.as_ref();
    let mut head = [0u8; 8];
    head.copy_from_slice(&bytes[..8]);
    u64::from_le_bytes(head)
}

fn index(packs: &[Arc<TxPack>]) -> Box<[Spot]> {
    let mut spots = Vec::with_capacity(packs.iter().map(|p| p.txids.len()).sum());
    let mut ahead = 0u32;
    for (block, pack) in (0u32..).zip(packs) {
        for (position, (txid, vsize)) in (0u32..).zip(pack.txids.iter().zip(&pack.vsizes)) {
            spots.push(Spot {
                key: key_of(txid),
                vsize_ahead: ahead,
                place: (block << POSITION_BITS) | position,
            });
            ahead = ahead.saturating_add(*vsize);
        }
    }
    spots.sort_unstable_by_key(|s| s.key);
    spots.into_boxed_slice()
}

impl Positions {
    /// The place of `txid` in `packs`, which must be the same on every call.
    pub(crate) fn find(&self, packs: &[Arc<TxPack>], txid: &Txid) -> Option<Position> {
        let spots = self.0.get_or_init(|| index(packs));
        let key = key_of(txid);
        let first = spots.partition_point(|s| s.key < key);
        spots[first..]
            .iter()
            .take_while(|s| s.key == key)
            .find_map(|spot| {
                let block = spot.place >> POSITION_BITS;
                let position = (spot.place & POSITION_MASK) as usize;
                let pack = packs.get(block as usize)?;
                (pack.txids.get(position) == Some(txid)).then(|| Position {
                    block,
                    rate: pack.fee_rates[position],
                    vsize_ahead: u64::from(spot.vsize_ahead),
                })
            })
    }

    /// Bytes held by the lazily built lookup table (`0` until first queried).
    pub(crate) fn estimated_bytes(&self) -> usize {
        self.0.get().map_or(0, |spots| spots.len() * ENTRY_BYTES)
    }
}
