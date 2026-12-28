//! The in-memory header chain: hash, header and median time past per height.
//!
//! Reads of the tip are lock-free (`ArcSwap`); everything else takes a short read lock.

use abyss_core::api::Tip;
use abyss_core::{BlockHash, Height};
use arc_swap::ArcSwap;
use bitcoin::block::Header;
use bitcoin::hashes::Hash;
use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use std::sync::Arc;

use crate::network::HeaderFacts;

/// Blocks in the median-time-past window (Core: the block and the 10 before it).
const MTP_WINDOW: usize = 11;
/// Room reserved at start for blocks still to come (about two years), so that the first one does
/// not double every table.
const HEADER_ROOM: usize = 100_000;
/// Headers hashed per worker thread chunk at startup.
const HASH_CHUNK: usize = 32_768;
/// Locator step doubles after this many single steps.
const LOCATOR_DENSE_STEPS: usize = 10;

/// One block of the best chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeaderEntry {
    /// The 80-byte header.
    pub header: Header,
    /// Its hash.
    pub hash: BlockHash,
    /// Median time past (as `getblockheader` reports `mediantime`).
    pub median_time: u32,
}

/// Why a header could not be connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ConnectError {
    /// The header's parent is not the current tip.
    #[error("header does not extend the tip")]
    NotTip,
}

struct Inner {
    /// Height of `entries[0]` (0 on mainnet; non-zero only for test chains).
    base: u32,
    entries: Vec<HeaderEntry>,
    /// `max_time[i]` is the latest header time of entries `0..=i`; header times alone go back and
    /// forth, so this is what can be searched.
    max_time: Vec<u32>,
    by_hash: FxHashMap<BlockHash, u32>,
}

/// The best chain of headers.
pub struct HeaderChain {
    inner: RwLock<Inner>,
    tip: ArcSwap<TipView>,
}

/// An immutable view of the tip.
#[derive(Debug, Clone, PartialEq)]
pub struct TipView {
    /// Tip height.
    pub height: u32,
    /// Tip hash.
    pub hash: BlockHash,
    /// The wire form served by `/api/tip`.
    pub api: Tip,
}

fn median_time_at(entries: &[HeaderEntry], index: usize, time: u32) -> u32 {
    let from = index.saturating_sub(MTP_WINDOW - 1);
    let mut window: Vec<u32> = entries[from..index].iter().map(|e| e.header.time).collect();
    window.push(time);
    window.sort_unstable();
    window[window.len() / 2]
}

fn max_times(entries: &[HeaderEntry]) -> Vec<u32> {
    let mut times = Vec::with_capacity(entries.len() + HEADER_ROOM);
    times.extend(entries.iter().scan(0, |latest, e| {
        *latest = e.header.time.max(*latest);
        Some(*latest)
    }));
    times
}

fn tip_view(base: u32, entries: &[HeaderEntry]) -> TipView {
    let last = entries.last().expect("a header chain is never empty");
    let height = base + (entries.len() as u32 - 1);
    TipView {
        height,
        hash: last.hash,
        api: Tip {
            height,
            hash: last.hash,
            time: last.header.time,
            median_time: last.median_time,
            difficulty: last.header.difficulty_float(),
        },
    }
}

/// Hash headers on all cores; the Jaguar's software SHA-256 makes this seconds, not milliseconds.
fn hash_all(headers: &[Header]) -> Vec<BlockHash> {
    let mut hashes = vec![BlockHash::all_zeros(); headers.len()];
    std::thread::scope(|scope| {
        for (src, dst) in headers
            .chunks(HASH_CHUNK)
            .zip(hashes.chunks_mut(HASH_CHUNK))
        {
            scope.spawn(move || {
                for (header, out) in src.iter().zip(dst.iter_mut()) {
                    *out = header.block_hash();
                }
            });
        }
    });
    hashes
}

impl HeaderChain {
    /// Build from headers starting at genesis. A broken parent link truncates the chain there.
    ///
    /// # Panics
    /// Never; an empty input yields `None`.
    #[must_use]
    pub fn from_headers(headers: &[Header]) -> Option<Self> {
        Self::from_headers_at(0, headers)
    }

    /// Build from headers whose first element sits at height `base`.
    #[must_use]
    pub fn from_headers_at(base: u32, headers: &[Header]) -> Option<Self> {
        let hashes = hash_all(headers);
        let mut entries: Vec<HeaderEntry> = Vec::with_capacity(headers.len() + HEADER_ROOM);
        for (header, hash) in headers.iter().zip(hashes) {
            if let Some(parent) = entries.last() {
                if header.prev_blockhash != parent.hash {
                    tracing::warn!(
                        height = base as usize + entries.len(),
                        "header chain broken; truncating"
                    );
                    break;
                }
            }
            let median_time = median_time_at(&entries, entries.len(), header.time);
            entries.push(HeaderEntry {
                header: *header,
                hash,
                median_time,
            });
        }
        if entries.is_empty() {
            return None;
        }
        let mut by_hash =
            FxHashMap::with_capacity_and_hasher(entries.len() + HEADER_ROOM, Default::default());
        by_hash.extend((base..).zip(&entries).map(|(h, e)| (e.hash, h)));
        let tip = ArcSwap::from_pointee(tip_view(base, &entries));
        let max_time = max_times(&entries);
        Some(Self {
            inner: RwLock::new(Inner {
                base,
                max_time,
                entries,
                by_hash,
            }),
            tip,
        })
    }

    /// The current tip (lock-free).
    #[must_use]
    /// Estimated heap bytes of the chain: entries, search times and the hash index.
    pub(crate) fn estimated_bytes(&self) -> usize {
        let inner = self.inner.read();
        inner.entries.capacity() * std::mem::size_of::<HeaderEntry>()
            + inner.max_time.capacity() * std::mem::size_of::<u32>()
            + inner.by_hash.capacity() * (std::mem::size_of::<(BlockHash, u32)>() + 1)
    }

    /// The tip as `/api/tip` shows it.
    pub fn tip(&self) -> Arc<TipView> {
        self.tip.load_full()
    }

    /// `(time, bits)` of every header, genesis first, for network analytics.
    ///
    /// Returns `None` unless the chain starts at genesis (`base == 0`); callers that do not
    /// start at genesis (test chains) cannot serve meaningful analytics.
    #[must_use]
    pub(crate) fn network_facts(&self) -> Option<Vec<HeaderFacts>> {
        let inner = self.inner.read();
        if inner.base != 0 {
            return None;
        }
        let mut facts = Vec::with_capacity(inner.entries.len());
        for entry in &inner.entries {
            facts.push(HeaderFacts {
                time: entry.header.time,
                bits: entry.header.bits.to_consensus(),
            });
        }
        Some(facts)
    }

    /// Height of `hash` on the best chain.
    #[must_use]
    pub fn height_of(&self, hash: &BlockHash) -> Option<u32> {
        self.inner.read().by_hash.get(hash).copied()
    }

    /// Entry at `height`.
    #[must_use]
    pub fn entry(&self, height: u32) -> Option<HeaderEntry> {
        let inner = self.inner.read();
        let index = height.checked_sub(inner.base)?;
        inner.entries.get(index as usize).copied()
    }

    /// Hash at `height`.
    #[must_use]
    pub fn hash_at(&self, height: u32) -> Option<BlockHash> {
        self.entry(height).map(|e| e.hash)
    }

    /// Entry and height for `hash`.
    #[must_use]
    pub fn entry_of(&self, hash: &BlockHash) -> Option<(u32, HeaderEntry)> {
        let inner = self.inner.read();
        let height = *inner.by_hash.get(hash)?;
        let entry = inner.entries[(height - inner.base) as usize];
        Some((height, entry))
    }

    /// Hash of the block after `height`, if any.
    #[must_use]
    pub fn next_hash(&self, height: u32) -> Option<BlockHash> {
        self.hash_at(height.checked_add(1)?)
    }

    /// Append a header that extends the tip; returns its height.
    ///
    /// # Errors
    /// [`ConnectError::NotTip`] when `header.prev_blockhash` is not the tip hash.
    pub fn connect(&self, header: Header) -> Result<u32, ConnectError> {
        let mut inner = self.inner.write();
        let tip_hash = inner.entries.last().map(|e| e.hash);
        if tip_hash != Some(header.prev_blockhash) {
            return Err(ConnectError::NotTip);
        }
        let hash = header.block_hash();
        let index = inner.entries.len();
        let median_time = median_time_at(&inner.entries, index, header.time);
        inner.entries.push(HeaderEntry {
            header,
            hash,
            median_time,
        });
        let latest = inner
            .max_time
            .last()
            .map_or(header.time, |t| header.time.max(*t));
        inner.max_time.push(latest);
        let height = inner.base + index as u32;
        inner.by_hash.insert(hash, height);
        self.tip
            .store(Arc::new(tip_view(inner.base, &inner.entries)));
        Ok(height)
    }

    /// Drop every header above `fork_height`; returns the dropped hashes (newest last).
    pub fn disconnect_to(&self, fork_height: u32) -> Vec<BlockHash> {
        let mut inner = self.inner.write();
        let keep = (fork_height.saturating_sub(inner.base) as usize + 1).min(inner.entries.len());
        let dropped: Vec<BlockHash> = inner.entries.drain(keep..).map(|e| e.hash).collect();
        inner.max_time.truncate(keep);
        for hash in &dropped {
            inner.by_hash.remove(hash);
        }
        if !dropped.is_empty() {
            self.tip
                .store(Arc::new(tip_view(inner.base, &inner.entries)));
        }
        dropped
    }

    /// The last block before the first block whose header time is after `time`, so every block up
    /// to the answer has `time <= t`. `None` when already the first block is later.
    #[must_use]
    pub fn last_height_at_or_before(&self, time: u32) -> Option<u32> {
        let inner = self.inner.read();
        let count = inner.max_time.partition_point(|latest| *latest <= time);
        let index = u32::try_from(count.checked_sub(1)?).ok()?;
        Some(inner.base + index)
    }

    /// Block locator: the tip, then exponentially sparser ancestors, ending at the first header.
    #[must_use]
    pub fn locator(&self) -> Vec<BlockHash> {
        let inner = self.inner.read();
        let mut out = Vec::new();
        let (mut index, mut step) = (inner.entries.len() - 1, 1usize);
        loop {
            out.push(inner.entries[index].hash);
            if index == 0 {
                return out;
            }
            if out.len() >= LOCATOR_DENSE_STEPS {
                step *= 2;
            }
            index = index.saturating_sub(step);
        }
    }

    /// Height of the confirmed `Height` newtype for convenience.
    #[must_use]
    pub fn tip_height(&self) -> Height {
        Height(self.tip.load().height)
    }

    /// Raw 80-byte headers for `heights` (used to persist).
    #[must_use]
    pub fn raw_headers(&self, from: u32) -> Vec<(Height, abyss_store::RawHeader)> {
        let inner = self.inner.read();
        let start = from.saturating_sub(inner.base) as usize;
        (inner.base + start as u32..)
            .zip(inner.entries.iter().skip(start))
            .map(|(h, e)| (Height(h), raw_header(&e.header)))
            .collect()
    }
}

/// Serialize a header to its 80 bytes.
#[must_use]
pub fn raw_header(header: &Header) -> abyss_store::RawHeader {
    let bytes = bitcoin::consensus::serialize(header);
    let mut out = [0u8; abyss_store::HEADER_LEN];
    out.copy_from_slice(&bytes);
    out
}

/// Parse 80 header bytes.
#[must_use]
pub fn parse_header(raw: &abyss_store::RawHeader) -> Option<Header> {
    bitcoin::consensus::deserialize(raw).ok()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use bitcoin::block::Version;
    use bitcoin::{CompactTarget, TxMerkleNode};

    pub(crate) fn header(prev: BlockHash, time: u32, nonce: u32) -> Header {
        Header {
            version: Version::ONE,
            prev_blockhash: prev,
            merkle_root: TxMerkleNode::all_zeros(),
            time,
            bits: CompactTarget::from_consensus(0x1d00_ffff),
            nonce,
        }
    }

    fn chain_of(len: u32) -> Vec<Header> {
        let mut out: Vec<Header> = Vec::new();
        for n in 0..len {
            let prev = out
                .last()
                .map_or_else(BlockHash::all_zeros, Header::block_hash);
            out.push(header(prev, 1_000 + n * 600, n));
        }
        out
    }

    #[test]
    fn tip_reflects_last_header() {
        let headers = chain_of(30);
        let chain = HeaderChain::from_headers(&headers).expect("chain");
        let tip = chain.tip();
        assert_eq!(tip.height, 29);
        assert_eq!(tip.hash, headers[29].block_hash());
        assert_eq!(chain.height_of(&headers[5].block_hash()), Some(5));
    }

    #[test]
    fn median_time_is_median_of_last_eleven() {
        let headers = chain_of(30);
        let chain = HeaderChain::from_headers(&headers).expect("chain");
        // Times ascend, so the median of blocks 19..=29 is block 24's time.
        assert_eq!(
            chain.entry(29).expect("entry").median_time,
            headers[24].time
        );
        assert_eq!(chain.entry(0).expect("entry").median_time, headers[0].time);
    }

    #[test]
    fn connect_requires_parent_to_be_tip() {
        let headers = chain_of(5);
        let chain = HeaderChain::from_headers(&headers).expect("chain");
        let orphan = header(headers[2].block_hash(), 9_999, 77);
        assert_eq!(chain.connect(orphan), Err(ConnectError::NotTip));
        let child = header(headers[4].block_hash(), 9_999, 78);
        assert_eq!(chain.connect(child), Ok(5));
        assert_eq!(chain.tip().height, 5);
    }

    #[test]
    fn disconnect_drops_blocks_above_the_fork() {
        let headers = chain_of(10);
        let chain = HeaderChain::from_headers(&headers).expect("chain");
        let dropped = chain.disconnect_to(6);
        assert_eq!(dropped.len(), 3);
        assert_eq!(chain.tip().height, 6);
        assert_eq!(chain.height_of(&headers[8].block_hash()), None);
    }

    #[test]
    fn broken_link_truncates_the_chain() {
        let mut headers = chain_of(10);
        headers[6] = header(BlockHash::all_zeros(), 5, 5);
        let chain = HeaderChain::from_headers(&headers).expect("chain");
        assert_eq!(chain.tip().height, 5);
    }

    #[test]
    fn locator_starts_at_tip_and_ends_at_first_header() {
        let headers = chain_of(200);
        let chain = HeaderChain::from_headers(&headers).expect("chain");
        let locator = chain.locator();
        assert_eq!(locator[0], headers[199].block_hash());
        assert_eq!(*locator.last().expect("non-empty"), headers[0].block_hash());
        assert!(locator.len() < 40);
    }

    #[test]
    fn base_offset_shifts_heights() {
        let headers = chain_of(5);
        let chain = HeaderChain::from_headers_at(1000, &headers).expect("chain");
        assert_eq!(chain.tip().height, 1004);
        assert_eq!(chain.hash_at(1002), Some(headers[2].block_hash()));
        assert_eq!(chain.hash_at(5), None);
    }

    #[test]
    fn empty_input_gives_no_chain() {
        assert!(HeaderChain::from_headers(&[]).is_none());
    }

    fn chain_at_times(times: &[u32]) -> HeaderChain {
        let mut headers: Vec<Header> = Vec::new();
        for (nonce, time) in (0..).zip(times) {
            let prev = headers
                .last()
                .map_or_else(BlockHash::all_zeros, Header::block_hash);
            headers.push(header(prev, *time, nonce));
        }
        HeaderChain::from_headers(&headers).expect("chain")
    }

    #[test]
    fn a_time_picks_the_last_block_before_the_first_later_one() {
        let chain = chain_at_times(&[100, 200, 150, 300, 250]);
        let cases = [
            (99, None),
            (100, Some(0)),
            (199, Some(0)),
            (200, Some(2)),
            (260, Some(2)),
            (300, Some(4)),
            (10_000, Some(4)),
        ];
        for (time, height) in cases {
            assert_eq!(chain.last_height_at_or_before(time), height, "t={time}");
        }
    }

    #[test]
    fn the_time_rule_follows_disconnects_and_connects() {
        let chain = chain_at_times(&[100, 200, 150, 300, 250]);
        chain.disconnect_to(2);
        assert_eq!(chain.last_height_at_or_before(10_000), Some(2));
        let tip = chain.tip().hash;
        chain.connect(header(tip, 220, 9)).expect("extends the tip");
        assert_eq!(chain.last_height_at_or_before(199), Some(0));
        assert_eq!(chain.last_height_at_or_before(219), Some(2));
        assert_eq!(chain.last_height_at_or_before(220), Some(3));
    }
}
