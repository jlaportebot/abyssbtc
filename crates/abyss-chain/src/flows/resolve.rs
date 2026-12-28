//! Getting one covered transaction with its input values and attributing it.

use super::history::{FlowItem, Position};
use super::job::FlowJob;
use super::{allocate, TxFlow};
use crate::core::Core;
use crate::txbuild::{build_tx_detail, TxData};
use abyss_core::api::TxStatus;
use abyss_core::script::address_of;
use abyss_core::{parse_block, BlockHash, ExplorerError, Txid};
use abyss_store::{Confirmation, Prevout};
use bitcoin::Transaction;
use std::sync::Arc;

fn upstream(what: impl Into<String>) -> ExplorerError {
    ExplorerError::Upstream(what.into())
}

/// Whether the input values needed for an analysis are there (a coinbase has none).
fn has_inputs(data: &TxData, at: Position) -> bool {
    data.prevouts.is_some() || at.tx_pos == 0
}

impl Core {
    /// Analyse `item` and record the result in `job`; the txid comes back with a failure.
    pub(crate) async fn analyse_one(
        self: &Arc<Self>,
        job: &FlowJob,
        item: FlowItem,
    ) -> Result<(), (Txid, ExplorerError)> {
        let flow = self.tx_flow(job, item).await.map_err(|e| (item.txid, e))?;
        job.results.lock().insert(item.txid, Arc::new(flow));
        Ok(())
    }

    async fn tx_flow(
        self: &Arc<Self>,
        job: &FlowJob,
        item: FlowItem,
    ) -> Result<TxFlow, ExplorerError> {
        let data = match item.at {
            Some(at) => self.confirmed_flow_tx(&item.txid, at).await?,
            None => self.resolve_tx(&item.txid).await?,
        };
        let detail = build_tx_detail(&data, TxStatus::mempool(0, false), &[])?;
        let own = address_of(job.target.script.as_bytes())
            .ok_or_else(|| upstream("the script has no address"))?;
        allocate(&own, &detail).ok_or_else(|| upstream("some input values are unknown"))
    }

    /// A confirmed transaction of known position: cached, stored, or asked from Core with one
    /// call (no block is ever downloaded for it) and then stored.
    async fn confirmed_flow_tx(
        self: &Arc<Self>,
        txid: &Txid,
        at: Position,
    ) -> Result<Arc<TxData>, ExplorerError> {
        if let Some(hit) = self.tx_cache.get(txid).await {
            if has_inputs(&hit, at) {
                return Ok(hit);
            }
        }
        let wanted = *txid;
        if let Some(record) = self.store_call(move |s| s.get_tx(&wanted)).await? {
            let data = TxData::from_record(record);
            if has_inputs(&data, at) {
                return Ok(Arc::new(data));
            }
        }
        let data = self.fetch_flow_tx(txid, at).await?;
        if has_inputs(&data, at) {
            self.persist_tx(txid, &data).await;
        }
        Ok(Arc::new(data))
    }

    async fn fetch_flow_tx(&self, txid: &Txid, at: Position) -> Result<TxData, ExplorerError> {
        let hash = self
            .headers
            .hash_at(at.height)
            .ok_or_else(|| upstream(format!("block {} left the best chain", at.height)))?;
        let confirmation = Some(Confirmation {
            height: at.height,
            tx_pos: at.tx_pos,
        });
        // A coinbase spends nothing, so a block already in memory holds all there is to know.
        let held = match at.tx_pos {
            0 => self.cached_coinbase(&hash, txid).await,
            _ => None,
        };
        let (raw, prevouts) = match held {
            Some(raw) => (raw, None),
            None => self.ask_for_tx(txid, &hash).await?,
        };
        Ok(TxData {
            raw,
            prevouts,
            confirmation,
            first_seen: None,
        })
    }

    async fn cached_coinbase(&self, hash: &BlockHash, txid: &Txid) -> Option<Vec<u8>> {
        let block = self.blocks.cached(hash).await?;
        let block = parse_block(&block).ok()?;
        let coinbase = block.tx(0).filter(|tx| tx.txid() == *txid)?;
        Some(coinbase.as_bytes().to_vec())
    }

    /// The transaction and its prevouts from one `getrawtransaction`, paced like block fetches
    /// of address scans so that a long history cannot flood the node.
    async fn ask_for_tx(
        &self,
        txid: &Txid,
        block: &BlockHash,
    ) -> Result<(Vec<u8>, Option<Vec<Prevout>>), ExplorerError> {
        self.addr
            .throttle
            .acquire(crate::address::ScanClass::Opening)
            .await;
        let facts = self.up.txs.tx_facts(txid, Some(block)).await?;
        let raw = facts
            .raw
            .ok_or_else(|| upstream(format!("Core sent no hex for {txid}")))?;
        let parsed: Transaction = bitcoin::consensus::deserialize(&raw)
            .map_err(|e| upstream(format!("transaction {txid}: {e}")))?;
        if parsed.compute_txid() != *txid {
            return Err(upstream(format!(
                "Core answered {txid} with another transaction"
            )));
        }
        Ok((raw, facts.prevouts))
    }
}
