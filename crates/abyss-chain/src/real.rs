//! Real upstreams: Core RPC + P2P and the electrs secondary index.

use crate::error::SourceError;
use crate::sources::{
    BlockSource, BoxFut, ChainSource, IndexSource, MempoolBootEntry, MempoolSource, ResolvedTx,
    SourceResult, StatsSource, TxFacts, TxSource,
};
use abyss_core::api::BlockStats;
use abyss_core::api::DbMemory;
use abyss_core::parse::parse_tx;
use abyss_core::{BlockHash, Height, OutPoint, ScriptHash, Txid};
use abyss_electrs::{ElectrsIndex, IndexError, IndexOptions};
use abyss_net::rpc::{MempoolLimits, RpcTx, RpcVin};
use abyss_net::{P2pError, P2pHandle, RpcClient, RpcError, SpentOutput, TxInvItem};
use abyss_store::Prevout;
use bitcoin::block::{Header, Version};
use bitcoin::CompactTarget;
use bytes::Bytes;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

const SATS_PER_BTC: f64 = 100_000_000.0;

/// Per-request bound on a single block or transaction fetch over P2P before falling back.
const P2P_FETCH_TIMEOUT: Duration = Duration::from_secs(20);
/// Bound on a whole batch of announced transactions.
const ANNOUNCED_BATCH_TIMEOUT: Duration = Duration::from_secs(20);
/// Headers returned by one `getheaders` (protocol maximum).
const MAX_HEADERS_PER_REPLY: usize = 2_000;

fn index_err(e: &IndexError) -> SourceError {
    SourceError::Other(format!("electrs index: {e}"))
}

// ---------------------------------------------------------------- electrs ----

/// State of the background electrs open.
#[derive(Clone)]
enum OpenState {
    Opening,
    Ready(Arc<ElectrsIndex>),
    Failed(String),
}

/// Threads that look up wallet addresses in the index at once; its database is on a hard disk.
const FUNDING_READERS: usize = 4;

/// The electrs secondary index, opened in the background.
pub struct ElectrsHandle {
    state: watch::Receiver<OpenState>,
}

impl ElectrsHandle {
    /// Start opening `primary` as a secondary instance; returns immediately.
    #[must_use]
    pub fn spawn(primary: PathBuf, secondary: PathBuf, opts: IndexOptions) -> Self {
        let (tx, rx) = watch::channel(OpenState::Opening);
        std::thread::spawn(move || {
            let started = Instant::now();
            let state = match ElectrsIndex::open_secondary(&primary, &secondary, &opts) {
                Ok(index) => {
                    tracing::info!(
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        "electrs index open"
                    );
                    OpenState::Ready(Arc::new(index))
                }
                Err(e) => {
                    tracing::error!(error = %e, "failed to open the electrs index");
                    OpenState::Failed(e.to_string())
                }
            };
            let _ = tx.send(state);
        });
        Self { state: rx }
    }

    fn ready(&self) -> SourceResult<Arc<ElectrsIndex>> {
        match &*self.state.borrow() {
            OpenState::Ready(index) => Ok(Arc::clone(index)),
            OpenState::Opening => Err(SourceError::Unavailable(
                "electrs index is still opening".into(),
            )),
            OpenState::Failed(e) => Err(SourceError::Unavailable(format!(
                "electrs index failed to open: {e}"
            ))),
        }
    }

    async fn with_index<T: Send + 'static>(
        &self,
        work: impl FnOnce(&ElectrsIndex) -> Result<T, IndexError> + Send + 'static,
    ) -> SourceResult<T> {
        let index = self.ready()?;
        let joined = tokio::task::spawn_blocking(move || work(&index)).await;
        joined
            .map_err(|e| SourceError::Other(format!("index task failed: {e}")))?
            .map_err(|e| index_err(&e))
    }
}

impl IndexSource for ElectrsHandle {
    fn memory(&self) -> Option<DbMemory> {
        let index = self.ready().ok()?;
        let stats = index.approximate_stats();
        Some(DbMemory {
            table_readers_bytes: stats.table_readers_bytes,
            block_cache_bytes: stats.block_cache_usage_bytes,
            memtable_bytes: stats.memtable_bytes,
        })
    }

    fn is_ready(&self) -> bool {
        matches!(&*self.state.borrow(), OpenState::Ready(_))
    }

    fn wait_ready(&self, timeout: Duration) -> BoxFut<'_, SourceResult<()>> {
        Box::pin(async move {
            let mut rx = self.state.clone();
            let waited =
                tokio::time::timeout(timeout, rx.wait_for(|s| !matches!(s, OpenState::Opening)))
                    .await;
            match waited {
                Err(_) => Err(SourceError::Timeout(
                    "electrs index is still opening".into(),
                )),
                Ok(_) => self.ready().map(|_| ()),
            }
        })
    }

    fn catch_up(&self) -> BoxFut<'_, SourceResult<Option<BlockHash>>> {
        Box::pin(self.with_index(|i| {
            i.catch_up()?;
            i.tip_hash()
        }))
    }

    fn tip_hash(&self) -> BoxFut<'_, SourceResult<Option<BlockHash>>> {
        Box::pin(self.with_index(ElectrsIndex::tip_hash))
    }

    fn txid_heights<'a>(&'a self, txid: &'a Txid) -> BoxFut<'a, SourceResult<Vec<Height>>> {
        let txid = *txid;
        Box::pin(self.with_index(move |i| i.txid_heights(&txid).map(|h| h.into_vec())))
    }

    fn funding_heights<'a>(
        &'a self,
        script: &'a ScriptHash,
    ) -> BoxFut<'a, SourceResult<Vec<Height>>> {
        let script = *script;
        Box::pin(self.with_index(move |i| i.funding_heights(&script)))
    }

    fn funding_heights_many<'a>(
        &'a self,
        scripts: &'a [ScriptHash],
    ) -> BoxFut<'a, SourceResult<Vec<Vec<Height>>>> {
        let scripts = scripts.to_vec();
        Box::pin(self.with_index(move |i| {
            let mut order: Vec<usize> = (0..scripts.len()).collect();
            order.sort_unstable_by_key(|n| scripts[*n]);
            let mut answers = vec![Vec::new(); scripts.len()];
            for n in order {
                answers[n] = i.funding_heights(&scripts[n])?;
            }
            Ok(answers)
        }))
    }

    fn has_funding_many<'a>(
        &'a self,
        scripts: &'a [ScriptHash],
    ) -> BoxFut<'a, SourceResult<Vec<bool>>> {
        let scripts = scripts.to_vec();
        Box::pin(self.with_index(move |i| i.has_funding_many(&scripts, FUNDING_READERS)))
    }

    fn spending_heights<'a>(
        &'a self,
        outpoints: &'a [OutPoint],
    ) -> BoxFut<'a, SourceResult<Vec<Vec<Height>>>> {
        let outpoints = outpoints.to_vec();
        Box::pin(self.with_index(move |i| {
            outpoints
                .iter()
                .map(|op| i.spending_heights(op).map(|h| h.into_vec()))
                .collect()
        }))
    }

    fn spending_heights_for_tx<'a>(
        &'a self,
        txid: &'a Txid,
        n_outputs: u32,
    ) -> BoxFut<'a, SourceResult<Vec<Vec<Height>>>> {
        let txid = *txid;
        Box::pin(self.with_index(move |i| {
            Ok(i.spending_heights_for_tx(&txid, n_outputs)?
                .into_iter()
                .map(|h| h.into_vec())
                .collect())
        }))
    }

    fn load_headers(&self) -> BoxFut<'_, SourceResult<Vec<Header>>> {
        Box::pin(self.with_index(ElectrsIndex::load_headers))
    }
}

// ---------------------------------------------------------------- Core ----

/// Core over RPC and P2P.
#[derive(Clone)]
pub struct CoreSources {
    rpc: RpcClient,
    p2p: P2pHandle,
}

impl CoreSources {
    /// Wrap the two clients.
    #[must_use]
    pub fn new(rpc: RpcClient, p2p: P2pHandle) -> Self {
        Self { rpc, p2p }
    }
}

async fn p2p_timed<T>(
    fut: impl std::future::Future<Output = Result<T, P2pError>>,
) -> Result<T, P2pError> {
    tokio::time::timeout(P2P_FETCH_TIMEOUT, fut)
        .await
        .unwrap_or(Err(P2pError::Timeout))
}

impl BlockSource for CoreSources {
    fn fetch_block<'a>(&'a self, hash: &'a BlockHash) -> BoxFut<'a, SourceResult<Bytes>> {
        Box::pin(async move {
            match p2p_timed(self.p2p.get_block(hash)).await {
                Ok(bytes) => return Ok(bytes),
                Err(e) => tracing::debug!(%hash, error = %e, "p2p block fetch failed; using RPC"),
            }
            let raw = self.rpc.getblock_raw(hash).await?;
            Ok(Bytes::from(raw))
        })
    }
}

fn prevouts_of(vin: &[RpcVin]) -> Option<Vec<Prevout>> {
    vin.iter()
        .map(|input| {
            input.prevout.as_ref().map(|p| Prevout {
                value: p.value,
                script_pubkey: p.script_pubkey.to_vec(),
            })
        })
        .collect()
}

fn prevouts_of_spent(spent: Vec<SpentOutput>) -> Vec<Prevout> {
    spent
        .into_iter()
        .map(|output| Prevout {
            value: output.value,
            script_pubkey: output.script_pubkey,
        })
        .collect()
}

impl TxSource for CoreSources {
    fn tx_facts<'a>(
        &'a self,
        txid: &'a Txid,
        block: Option<&'a BlockHash>,
    ) -> BoxFut<'a, SourceResult<TxFacts>> {
        Box::pin(async move {
            let tx = self.rpc.getrawtransaction_spends(txid, block).await?;
            let is_coinbase = tx.vin.first().is_some_and(|v| v.coinbase.is_some());
            Ok(TxFacts {
                prevouts: if is_coinbase {
                    None
                } else {
                    prevouts_of(&tx.vin)
                },
                raw: tx.hex,
            })
        })
    }

    fn tx_raw<'a>(
        &'a self,
        txid: &'a Txid,
        block: Option<&'a BlockHash>,
    ) -> BoxFut<'a, SourceResult<Vec<u8>>> {
        Box::pin(async move {
            if block.is_none() {
                if let Ok(bytes) = p2p_timed(self.p2p.get_tx(txid)).await {
                    return Ok(bytes.to_vec());
                }
            }
            Ok(self.rpc.getrawtransaction_raw(txid, block).await?)
        })
    }

    fn confirmed_prevout<'a>(
        &'a self,
        txid: &'a Txid,
        vout: u32,
    ) -> BoxFut<'a, SourceResult<Option<Prevout>>> {
        Box::pin(async move {
            let out = self.rpc.gettxout_confirmed(txid, vout).await?;
            Ok(out.map(|o| Prevout {
                value: o.value,
                script_pubkey: o.script_pubkey.to_vec(),
            }))
        })
    }
}

impl StatsSource for CoreSources {
    fn block_stats<'a>(&'a self, hash: &'a BlockHash) -> BoxFut<'a, SourceResult<BlockStats>> {
        Box::pin(async move { Ok(self.rpc.getblockstats(hash).await?) })
    }

    fn block_spent<'a>(
        &'a self,
        hash: &'a BlockHash,
    ) -> BoxFut<'a, SourceResult<Option<Vec<Vec<Prevout>>>>> {
        Box::pin(async move {
            match self.rpc.spent_outputs(hash).await {
                Ok(spent) => Ok(Some(spent.into_iter().map(prevouts_of_spent).collect())),
                Err(e) if e.is_rest_refusal() => Ok(None),
                // Core's 404 about this one block.
                Err(e @ RpcError::RestStatus { status: 404, .. }) => {
                    Err(SourceError::NotFound(e.to_string()))
                }
                Err(e) => Err(e.into()),
            }
        })
    }

    fn block_resolved<'a>(
        &'a self,
        hash: &'a BlockHash,
    ) -> BoxFut<'a, SourceResult<Vec<ResolvedTx>>> {
        Box::pin(async move {
            let block = self.rpc.getblock_v3(hash).await?;
            Ok(block.tx.iter().map(resolved_of).collect())
        })
    }
}

/// What a resolved block says about one of its transactions.
fn resolved_of(tx: &RpcTx) -> ResolvedTx {
    let coinbase = tx.vin.first().is_some_and(|v| v.coinbase.is_some());
    ResolvedTx {
        txid: tx.txid,
        fee: tx.fee,
        prevouts: if coinbase { None } else { prevouts_of(&tx.vin) },
        prevout_heights: if coinbase {
            Vec::new()
        } else {
            heights_of(&tx.vin)
        },
    }
}

/// The creating height of every prevout; empty when one is missing.
fn heights_of(vin: &[RpcVin]) -> Vec<u32> {
    let heights: Option<Vec<u32>> = vin
        .iter()
        .map(|input| input.prevout.as_ref().and_then(|p| p.height))
        .collect();
    heights.unwrap_or_default()
}

fn header_of(info: &abyss_net::rpc::HeaderInfo) -> SourceResult<Header> {
    let bits = u32::from_str_radix(&info.bits, 16)
        .map_err(|e| SourceError::Other(format!("bad bits {}: {e}", info.bits)))?;
    Ok(Header {
        version: Version::from_consensus(info.version),
        prev_blockhash: info
            .previous_block_hash
            .unwrap_or_else(bitcoin::hashes::Hash::all_zeros),
        merkle_root: info.merkle_root,
        time: info.time,
        bits: CompactTarget::from_consensus(bits),
        nonce: info.nonce,
    })
}

impl CoreSources {
    /// Walk back from the best block over RPC until a locator hash is reached (P2P fallback).
    async fn headers_via_rpc(&self, locator: &[BlockHash]) -> SourceResult<Vec<Header>> {
        let mut hash = self.rpc.getbestblockhash().await?;
        let mut out = Vec::new();
        while !locator.contains(&hash) {
            if out.len() >= MAX_HEADERS_PER_REPLY {
                return Err(SourceError::Other(
                    "locator not reached within 2000 headers".into(),
                ));
            }
            let info = self.rpc.getblockheader(&hash).await?;
            let header = header_of(&info)?;
            hash = header.prev_blockhash;
            out.push(header);
        }
        out.reverse();
        Ok(out)
    }
}

impl ChainSource for CoreSources {
    fn best_block_hash(&self) -> BoxFut<'_, SourceResult<BlockHash>> {
        Box::pin(async move { Ok(self.rpc.getbestblockhash().await?) })
    }

    fn headers_after<'a>(
        &'a self,
        locator: &'a [BlockHash],
    ) -> BoxFut<'a, SourceResult<Vec<Header>>> {
        Box::pin(async move {
            match self.p2p.get_headers(locator, None).await {
                Ok(headers) => Ok(headers),
                Err(e) => {
                    tracing::debug!(error = %e, "p2p getheaders failed; using RPC");
                    self.headers_via_rpc(locator).await
                }
            }
        })
    }

    fn ping(&self) -> BoxFut<'_, SourceResult<(u32, Duration)>> {
        Box::pin(async move {
            let started = Instant::now();
            let height = self.rpc.getblockcount().await?;
            Ok((height, started.elapsed()))
        })
    }
}

impl MempoolSource for CoreSources {
    fn mempool_snapshot(&self) -> BoxFut<'_, SourceResult<Vec<MempoolBootEntry>>> {
        Box::pin(async move {
            let map = self.rpc.getrawmempool_verbose().await?;
            Ok(map
                .into_iter()
                .map(|(txid, e)| boot_entry(txid, &e))
                .collect())
        })
    }

    fn mempool_entry<'a>(&'a self, txid: &'a Txid) -> BoxFut<'a, SourceResult<MempoolBootEntry>> {
        Box::pin(async move {
            let entry = self.rpc.getmempoolentry(txid).await?;
            Ok(boot_entry(*txid, &entry))
        })
    }

    fn fee_floor(&self) -> BoxFut<'_, SourceResult<u64>> {
        Box::pin(async move { Ok(floor_sat_kvb(&self.rpc.getmempoolinfo().await?)) })
    }

    fn mempool_txids(&self) -> BoxFut<'_, SourceResult<Vec<Txid>>> {
        Box::pin(async move { Ok(self.rpc.getrawmempool_txids().await?) })
    }

    fn fetch_announced<'a>(&'a self, items: &'a [TxInvItem]) -> BoxFut<'a, Vec<(Txid, Vec<u8>)>> {
        Box::pin(async move {
            let txids: Vec<Txid> = items
                .iter()
                .copied()
                .filter_map(|i| {
                    if let TxInvItem::Txid(t) = i {
                        Some(t)
                    } else {
                        None
                    }
                })
                .collect();
            let wtxids: Vec<_> = items
                .iter()
                .copied()
                .filter_map(|i| {
                    if let TxInvItem::Wtxid(w) = i {
                        Some(w)
                    } else {
                        None
                    }
                })
                .collect();
            let mut out = Vec::with_capacity(items.len());
            let work = async {
                let mut by_txid = self.p2p.get_txs(&txids);
                while let Some(item) = by_txid.next().await {
                    if let Ok((_, raw)) = item {
                        out.extend(txid_of(&raw).map(|t| (t, raw.to_vec())));
                    }
                }
                let mut by_wtxid = self.p2p.get_txs_by_wtxid(&wtxids);
                while let Some(item) = by_wtxid.next().await {
                    if let Ok((_, raw)) = item {
                        out.extend(txid_of(&raw).map(|t| (t, raw.to_vec())));
                    }
                }
            };
            let _ = tokio::time::timeout(ANNOUNCED_BATCH_TIMEOUT, work).await;
            out
        })
    }
}

/// The larger of the two floors, converted from BTC to sat per 1000 vB.
fn floor_sat_kvb(limits: &MempoolLimits) -> u64 {
    let rate = limits.min_relay_tx_fee.max(limits.mempool_min_fee);
    (rate * SATS_PER_BTC).round() as u64
}

fn boot_entry(txid: Txid, e: &abyss_net::rpc::MempoolEntry) -> MempoolBootEntry {
    MempoolBootEntry {
        txid,
        fee: e.fees.base,
        vsize: e.vsize,
        weight: e.weight,
        time: u32::try_from(e.time).unwrap_or(u32::MAX),
    }
}

fn txid_of(raw: &[u8]) -> Option<Txid> {
    parse_tx(raw).ok().map(|tx| tx.txid())
}

#[cfg(test)]
mod floor_tests {
    use super::*;

    #[test]
    fn the_floor_is_the_larger_of_the_relay_and_the_purge_floor() {
        let limits = |min_relay_tx_fee, mempool_min_fee| MempoolLimits {
            min_relay_tx_fee,
            mempool_min_fee,
        };
        assert_eq!(floor_sat_kvb(&limits(1e-6, 1.84e-6)), 184);
        assert_eq!(floor_sat_kvb(&limits(1e-6, 1e-6)), 100);
        assert_eq!(floor_sat_kvb(&limits(1e-5, 0.0)), 1_000);
    }
}

#[cfg(test)]
mod resolved_tests {
    use super::*;

    fn tx(vin: &str) -> RpcTx {
        let id = "a1075db55d416d3ca199f55b6084e2115b9345e16c5cf302fc80e9d5fbf5d48d";
        let json = format!(
            r#"{{"txid":"{id}","hash":"{id}","version":2,"size":1,"vsize":1,"weight":4,
                "locktime":0,"fee":0.00000001,"vin":[{vin}],"vout":[]}}"#
        );
        serde_json::from_str(&json).expect("tx")
    }

    fn input(height: &str) -> String {
        format!(
            r#"{{"sequence":0,"prevout":{{{height}"value":0.00000002,
                "scriptPubKey":{{"hex":"51"}}}}}}"#
        )
    }

    #[test]
    fn keeps_the_creating_height_of_every_prevout() {
        let vin = format!("{},{}", input(r#""height":7,"#), input(r#""height":900,"#));
        assert_eq!(resolved_of(&tx(&vin)).prevout_heights, vec![7, 900]);
    }

    #[test]
    fn gives_no_heights_when_one_prevout_lacks_its_height() {
        let vin = format!("{},{}", input(r#""height":7,"#), input(""));
        let resolved = resolved_of(&tx(&vin));
        assert!(resolved.prevout_heights.is_empty());
        assert_eq!(resolved.prevouts.map(|p| p.len()), Some(2));
    }

    #[test]
    fn the_coinbase_has_neither_prevouts_nor_heights() {
        let resolved = resolved_of(&tx(r#"{"sequence":0,"coinbase":"00"}"#));
        assert_eq!(resolved.prevouts, None);
        assert!(resolved.prevout_heights.is_empty());
    }
}
