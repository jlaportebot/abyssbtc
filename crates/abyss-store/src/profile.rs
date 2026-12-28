//! Block profiles: their stored form and their column family.
//!
//! A record is keyed by block hash and written with the block (or later, on its own, for a block
//! resolved before profiles existed). Like a derived index it is not in the GC log: a profile is a
//! few kilobytes and outlives the transactions it was made from. A record of an unknown version
//! reads as absent, so it is made again.

use crate::codec::{put_f64, put_varint, Reader};
use crate::error::{codec, rocks, CodecError, Result};
use crate::store::{Store, CF_PROFILES};
use abyss_core::profile::{AgeBand, BlockProfile, LargeTx, ScriptTotal, AGE_BANDS};
use abyss_core::{BlockHash, Height, ScriptType, Txid};
use bitcoin::hashes::Hash;
use rocksdb::{IteratorMode, WriteBatch};

/// Bytes 0 and 1.. of every version: the version, then the height as a varint. Rollback reads no
/// more than that.
const VERSION: u8 = 1;
/// Smallest encoded sizes, used to bound the lists.
const MIN_TOTAL_LEN: usize = 3;
const MIN_LARGE_LEN: usize = 32 + 6;
/// The script types by their stored code. Append only.
const CODES: [ScriptType; 10] = [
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

type Decoded<T> = std::result::Result<T, CodecError>;

pub(crate) fn encode(profile: &BlockProfile, buf: &mut Vec<u8>) {
    buf.push(VERSION);
    put_varint(buf, u64::from(profile.height));
    for count in [
        profile.time,
        profile.tx_count,
        profile.segwit_txs,
        profile.rbf_txs,
    ] {
        put_varint(buf, u64::from(count));
    }
    put_varint(buf, profile.op_return_bytes);
    put_f64(buf, profile.coin_days_destroyed);
    put_totals(buf, &profile.outputs);
    put_totals(buf, &profile.inputs);
    for band in &profile.age_bands {
        put_varint(buf, u64::from(band.count));
        put_varint(buf, band.value);
    }
    put_largest(buf, &profile.largest);
}

fn put_totals(buf: &mut Vec<u8>, totals: &[ScriptTotal]) {
    put_varint(buf, totals.len() as u64);
    for total in totals {
        // Every type is in CODES, which the tests check.
        let code = CODES.iter().position(|kind| *kind == total.script_type);
        buf.push(code.unwrap_or(CODES.len() - 1) as u8);
        put_varint(buf, u64::from(total.count));
        put_varint(buf, total.value);
    }
}

fn put_largest(buf: &mut Vec<u8>, largest: &[LargeTx]) {
    put_varint(buf, largest.len() as u64);
    for tx in largest {
        buf.extend_from_slice(&tx.txid.to_byte_array());
        for amount in [tx.value_out, tx.to_self, tx.fee] {
            put_varint(buf, amount);
        }
        for count in [tx.vsize, tx.n_in, tx.n_out] {
            put_varint(buf, u64::from(count));
        }
    }
}

/// The record of block `hash`; `None` for a version this build does not know.
pub(crate) fn decode(hash: BlockHash, bytes: &[u8]) -> Decoded<Option<BlockProfile>> {
    let mut r = Reader::new(bytes);
    if r.u8("version")? != VERSION {
        return Ok(None);
    }
    let height = r.varint_u32("height")?;
    let time = r.varint_u32("time")?;
    let tx_count = r.varint_u32("tx_count")?;
    let segwit_txs = r.varint_u32("segwit_txs")?;
    let rbf_txs = r.varint_u32("rbf_txs")?;
    let op_return_bytes = r.varint("op_return_bytes")?;
    let coin_days_destroyed = r.f64("coin_days_destroyed")?;
    let outputs = read_totals(&mut r)?;
    let inputs = read_totals(&mut r)?;
    let mut age_bands = [AgeBand::default(); AGE_BANDS];
    for band in &mut age_bands {
        band.count = r.varint_u32("band count")?;
        band.value = r.varint("band value")?;
    }
    let largest = read_largest(&mut r)?;
    r.finish()?;
    Ok(Some(BlockProfile {
        height,
        hash,
        time,
        outputs,
        inputs,
        op_return_bytes,
        segwit_txs,
        rbf_txs,
        tx_count,
        coin_days_destroyed,
        age_bands,
        largest,
    }))
}

fn read_totals(r: &mut Reader<'_>) -> Decoded<Vec<ScriptTotal>> {
    let len = r.count(MIN_TOTAL_LEN, "script totals")?;
    (0..len)
        .map(|_| {
            let code = usize::from(r.u8("script type")?);
            let script_type = *CODES
                .get(code)
                .ok_or(CodecError::InvalidValue("unknown script type code"))?;
            Ok(ScriptTotal {
                script_type,
                count: r.varint_u32("count")?,
                value: r.varint("value")?,
            })
        })
        .collect()
}

fn read_largest(r: &mut Reader<'_>) -> Decoded<Vec<LargeTx>> {
    let len = r.count(MIN_LARGE_LEN, "largest")?;
    (0..len)
        .map(|_| {
            Ok(LargeTx {
                txid: Txid::from_byte_array(r.array::<32>("txid")?),
                value_out: r.varint("value_out")?,
                to_self: r.varint("to_self")?,
                fee: r.varint("fee")?,
                vsize: r.varint_u32("vsize")?,
                n_in: r.varint_u32("n_in")?,
                n_out: r.varint_u32("n_out")?,
            })
        })
        .collect()
}

/// The height every version keeps after its version byte.
fn height_of(bytes: &[u8]) -> Decoded<u32> {
    let mut r = Reader::new(bytes);
    r.u8("version")?;
    r.varint_u32("height")
}

impl Store {
    /// Store the profile of an already stored block.
    pub fn put_block_profile(&self, profile: &BlockProfile) -> Result<()> {
        let _writer = self.writer.lock();
        let mut batch = WriteBatch::default();
        self.stage_profile(&mut batch, profile)?;
        self.db
            .write(batch)
            .map_err(rocks("writing a block profile"))
    }

    pub(crate) fn stage_profile(
        &self,
        batch: &mut WriteBatch,
        profile: &BlockProfile,
    ) -> Result<()> {
        let mut buf = Vec::new();
        encode(profile, &mut buf);
        batch.put_cf(self.cf(CF_PROFILES)?, profile.hash.to_byte_array(), buf);
        Ok(())
    }

    /// The profile of a block, if one of a known version is stored.
    pub fn block_profile(&self, hash: &BlockHash) -> Result<Option<BlockProfile>> {
        let raw = self
            .db
            .get_pinned_cf(self.cf(CF_PROFILES)?, hash.to_byte_array())
            .map_err(rocks("reading a block profile"))?;
        match raw {
            Some(bytes) => decode(*hash, &bytes).map_err(codec("decoding a block profile")),
            None => Ok(None),
        }
    }

    /// Every profile of a known version at `from` or above: one sequential scan, used once at
    /// start-up.
    pub fn block_profiles_from(&self, from: Height) -> Result<Vec<BlockProfile>> {
        let mut out = Vec::new();
        self.scan_profiles(|hash, height, value| {
            if height >= from.0 {
                out.extend(decode(hash, value).map_err(codec("decoding a block profile"))?);
            }
            Ok(())
        })?;
        Ok(out)
    }

    /// Delete the profiles above `height`. The caller holds the writer lock.
    pub(crate) fn drop_profiles_above(&self, height: u32) -> Result<()> {
        let cf = self.cf(CF_PROFILES)?;
        let mut batch = WriteBatch::default();
        self.scan_profiles(|hash, found, _| {
            if found > height {
                batch.delete_cf(cf, hash.to_byte_array());
            }
            Ok(())
        })?;
        self.db
            .write(batch)
            .map_err(rocks("deleting block profiles above the fork"))
    }

    fn scan_profiles(
        &self,
        mut each: impl FnMut(BlockHash, u32, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let cf = self.cf(CF_PROFILES)?;
        for item in self.db.iterator_cf(cf, IteratorMode::Start) {
            let (key, value) = item.map_err(rocks("scanning block profiles"))?;
            let Ok(bytes) = <[u8; 32]>::try_from(key.as_ref()) else {
                continue;
            };
            let height = height_of(&value).map_err(codec("decoding a block profile height"))?;
            each(BlockHash::from_byte_array(bytes), height, &value)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BlockRecord, StoreConfig};

    fn profile(height: u32) -> BlockProfile {
        let mut hash = [0; 32];
        hash[..4].copy_from_slice(&height.to_be_bytes());
        let total = |script_type, count| ScriptTotal {
            script_type,
            count,
            value: u64::MAX / 3,
        };
        BlockProfile {
            height,
            hash: BlockHash::from_byte_array(hash),
            time: 1_800_000_000,
            outputs: CODES.iter().map(|&kind| total(kind, 7)).collect(),
            inputs: vec![total(ScriptType::P2tr, u32::MAX)],
            op_return_bytes: 41_230,
            segwit_txs: 3_100,
            rbf_txs: 2_100,
            tx_count: 3_204,
            coin_days_destroyed: 1_234_567.89,
            age_bands: [AgeBand {
                count: 4_000,
                value: 99,
            }; AGE_BANDS],
            largest: vec![LargeTx {
                txid: Txid::from_byte_array([9; 32]),
                value_out: 900,
                to_self: 100,
                fee: 5,
                vsize: 200,
                n_in: 1,
                n_out: 2,
            }],
        }
    }

    fn record(height: u32) -> BlockRecord {
        BlockRecord {
            height: Height(height),
            size: 1,
            weight: 4,
            tx_count: 1,
            median_time: 0,
            stats: None,
            pool: None,
            coinbase: None,
            weighted_avg: true,
            fine_rates: true,
        }
    }

    fn open(path: &std::path::Path) -> Store {
        Store::open(path, StoreConfig::default()).expect("open")
    }

    fn put(store: &Store, profile: &BlockProfile) {
        store
            .put_block_bundle_profiled(
                &profile.hash,
                &record(profile.height),
                &[],
                &[],
                Some(profile),
            )
            .expect("put");
    }

    #[test]
    fn a_profile_written_with_its_block_reads_back_after_a_reopen() {
        let dir = tempfile::tempdir().expect("dir");
        let store = open(dir.path());
        let wanted = profile(100);
        put(&store, &wanted);
        drop(store);
        let store = open(dir.path());
        assert_eq!(
            store.block_profile(&wanted.hash).expect("read"),
            Some(wanted)
        );
        assert_eq!(store.block_profile(&profile(101).hash).expect("read"), None);
    }

    #[test]
    fn profiles_from_a_height_skip_the_older_ones() {
        let dir = tempfile::tempdir().expect("dir");
        let store = open(dir.path());
        for height in [5, 10, 11] {
            store.put_block_profile(&profile(height)).expect("put");
        }
        let mut got = store.block_profiles_from(Height(10)).expect("scan");
        got.sort_by_key(|p| p.height);
        assert_eq!(got, vec![profile(10), profile(11)]);
    }

    #[test]
    fn a_rollback_removes_the_profiles_above_the_fork_only() {
        let dir = tempfile::tempdir().expect("dir");
        let store = open(dir.path());
        put(&store, &profile(10));
        put(&store, &profile(11));
        store.put_block_profile(&profile(12)).expect("put");
        store.rollback_above(Height(10)).expect("rollback");
        let left = store.block_profiles_from(Height(0)).expect("scan");
        assert_eq!(left, vec![profile(10)]);
    }

    #[test]
    fn a_record_of_an_unknown_version_reads_as_absent_and_still_rolls_back() {
        let dir = tempfile::tempdir().expect("dir");
        let store = open(dir.path());
        let wanted = profile(100);
        let mut bytes = Vec::new();
        encode(&wanted, &mut bytes);
        bytes[0] = VERSION + 1;
        let cf = store.cf(CF_PROFILES).expect("cf");
        let key = wanted.hash.to_byte_array();
        store.db.put_cf(cf, key, bytes).expect("put");
        assert_eq!(store.block_profile(&wanted.hash).expect("read"), None);
        assert!(store
            .block_profiles_from(Height(0))
            .expect("scan")
            .is_empty());
        store.rollback_above(Height(99)).expect("rollback");
        assert!(store.db.get_cf(cf, key).expect("get").is_none());
    }

    #[test]
    fn a_damaged_record_is_an_error() {
        let wanted = profile(100);
        let mut bytes = Vec::new();
        encode(&wanted, &mut bytes);
        for len in 0..bytes.len() {
            assert!(decode(wanted.hash, &bytes[..len]).is_err(), "cut at {len}");
        }
    }

    #[test]
    fn a_store_written_before_profiles_opens() {
        let dir = tempfile::tempdir().expect("dir");
        let mut store = open(dir.path());
        store
            .put_block_bundle(&profile(1).hash, &record(1), &[], &[])
            .expect("put");
        store.db.drop_cf(CF_PROFILES).expect("drop");
        drop(store);
        let store = open(dir.path());
        assert_eq!(store.block_profile(&profile(1).hash).expect("read"), None);
        assert!(store.block(&profile(1).hash).expect("block").is_some());
    }
}
