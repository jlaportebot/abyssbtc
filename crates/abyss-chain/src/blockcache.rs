//! Raw block cache: byte-weighted, single-flight, with the newest blocks pinned.

use crate::sources::BlockSource;
use abyss_core::{BlockHash, ExplorerError};
use bitcoin::block::Header;
use bytes::Bytes;
use moka::future::Cache;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::Arc;

const HEADER_LEN: usize = 80;

/// Shared cache of serialized blocks.
pub struct BlockCache {
    cache: Cache<BlockHash, Bytes>,
    pinned: Mutex<VecDeque<(BlockHash, Bytes)>>,
    pin_capacity: usize,
    source: Arc<dyn BlockSource>,
}

/// Check that `bytes` is a block with the expected hash (header only: microseconds).
fn verify(hash: &BlockHash, bytes: &Bytes) -> Result<(), ExplorerError> {
    let header_bytes = bytes
        .get(..HEADER_LEN)
        .ok_or_else(|| ExplorerError::Upstream(format!("block {hash}: truncated block")))?;
    let header: Header = bitcoin::consensus::deserialize(header_bytes)
        .map_err(|e| ExplorerError::Upstream(format!("block {hash}: bad header: {e}")))?;
    if header.block_hash() == *hash {
        return Ok(());
    }
    Err(ExplorerError::Upstream(format!(
        "source returned a different block than {hash}"
    )))
}

impl BlockCache {
    /// A cache of at most `capacity_bytes`, keeping the newest `pin_capacity` blocks resident.
    #[must_use]
    pub fn new(source: Arc<dyn BlockSource>, capacity_bytes: u64, pin_capacity: usize) -> Self {
        let cache = Cache::builder()
            .max_capacity(capacity_bytes)
            .weigher(|_, block: &Bytes| u32::try_from(block.len()).unwrap_or(u32::MAX))
            .build();
        Self {
            cache,
            pinned: Mutex::new(VecDeque::new()),
            pin_capacity,
            source,
        }
    }

    /// The block, fetching it once however many callers ask at the same time.
    ///
    /// # Errors
    /// [`ExplorerError`] when the source fails or returns the wrong block.
    pub async fn get(&self, hash: &BlockHash) -> Result<Bytes, ExplorerError> {
        if let Some(hit) = self.pinned_hit(hash) {
            return Ok(hit);
        }
        let source = Arc::clone(&self.source);
        let wanted = *hash;
        let fetched = self
            .cache
            .try_get_with(wanted, async move {
                let bytes = source
                    .fetch_block(&wanted)
                    .await
                    .map_err(ExplorerError::from)?;
                verify(&wanted, &bytes)?;
                Ok::<_, ExplorerError>(bytes)
            })
            .await;
        fetched.map_err(|e| (*e).clone())
    }

    /// A block already held in memory (pinned or cached), without touching the source.
    pub async fn cached(&self, hash: &BlockHash) -> Option<Bytes> {
        if let Some(hit) = self.pinned_hit(hash) {
            return Some(hit);
        }
        self.cache.get(hash).await
    }

    /// Fetch from the source without inserting: long scans must not evict hot blocks.
    ///
    /// # Errors
    /// [`ExplorerError`] when the source fails or returns the wrong block.
    pub async fn fetch_for_scan(&self, hash: &BlockHash) -> Result<Bytes, ExplorerError> {
        let bytes = self
            .source
            .fetch_block(hash)
            .await
            .map_err(ExplorerError::from)?;
        verify(hash, &bytes)?;
        Ok(bytes)
    }

    /// Bytes of the blocks currently cached (the pinned ones are among them).
    pub(crate) fn weighted_size(&self) -> u64 {
        self.cache.weighted_size()
    }

    /// Keep `bytes` resident as one of the newest blocks (and cache it).
    pub async fn pin(&self, hash: BlockHash, bytes: Bytes) {
        {
            let mut pinned = self.pinned.lock();
            pinned.retain(|(h, _)| *h != hash);
            pinned.push_back((hash, bytes.clone()));
            while pinned.len() > self.pin_capacity {
                pinned.pop_front();
            }
        }
        self.cache.insert(hash, bytes).await;
    }

    /// Forget `hashes` (disconnected by a reorg).
    pub async fn invalidate(&self, hashes: &[BlockHash]) {
        self.pinned.lock().retain(|(h, _)| !hashes.contains(h));
        for hash in hashes {
            self.cache.invalidate(hash).await;
        }
    }

    fn pinned_hit(&self, hash: &BlockHash) -> Option<Bytes> {
        let pinned = self.pinned.lock();
        pinned
            .iter()
            .find(|(h, _)| h == hash)
            .map(|(_, b)| b.clone())
    }
}
