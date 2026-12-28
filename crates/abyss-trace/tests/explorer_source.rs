//! `ExplorerSource` adapts any `Explorer` into a `TraceSource`.

mod common;

use abyss_core::api::*;
use abyss_core::explorer::{AddressStreamEvent, ChainEvent};
use abyss_core::{BlockId, Explorer, ExplorerError, ExplorerResult, Fresh, Freshness, Txid};
use abyss_trace::{start_trace, ExplorerSource, TraceParams, TraceSource};
use common::{collect, out, Chain, FakeSource};
use std::sync::Arc;
use tokio::sync::{broadcast, mpsc};

/// Serves tx and outspends from a fake chain; everything else is unreachable.
struct MockExplorer(FakeSource);

fn immutable<T>(value: T) -> Fresh<T> {
    Fresh::new(value, Freshness::Immutable)
}

impl Explorer for MockExplorer {
    fn tip(&self) -> Fresh<Tip> {
        unimplemented!("not used by the tracer")
    }
    async fn blocks(&self, _: Option<u32>, _: u32) -> ExplorerResult<Vec<BlockSummary>> {
        unimplemented!("not used by the tracer")
    }
    async fn block(&self, _: BlockId) -> ExplorerResult<BlockSummary> {
        unimplemented!("not used by the tracer")
    }
    async fn block_txs(&self, _: BlockId, _: u32, _: u32) -> ExplorerResult<BlockTxs> {
        unimplemented!("not used by the tracer")
    }
    async fn tx(&self, txid: Txid) -> ExplorerResult<TxDetail> {
        let detail = self.0.tx(txid).await?;
        Ok(immutable(detail.as_ref().clone()))
    }
    async fn tx_outspends(&self, txid: Txid) -> ExplorerResult<Vec<Outspend>> {
        Ok(immutable(self.0.outspends(txid).await?.to_vec()))
    }
    async fn tx_raw(&self, _: Txid) -> ExplorerResult<Arc<[u8]>> {
        unimplemented!("not used by the tracer")
    }
    async fn address(&self, _: &str) -> ExplorerResult<AddressInfo> {
        unimplemented!("not used by the tracer")
    }
    async fn address_txs(&self, _: &str, _: Option<u32>, _: u32) -> ExplorerResult<AddressTxs> {
        unimplemented!("not used by the tracer")
    }
    async fn address_utxos(&self, _: &str) -> ExplorerResult<Vec<Utxo>> {
        unimplemented!("not used by the tracer")
    }
    fn address_stream(&self, _: &str) -> Result<mpsc::Receiver<AddressStreamEvent>, ExplorerError> {
        unimplemented!("not used by the tracer")
    }
    fn mempool(&self) -> Fresh<Arc<MempoolInfo>> {
        unimplemented!("not used by the tracer")
    }
    fn mempool_recent(&self, _: u32) -> Fresh<Vec<MempoolTx>> {
        unimplemented!("not used by the tracer")
    }
    fn fees(&self) -> Fresh<Fees> {
        unimplemented!("not used by the tracer")
    }
    async fn search(&self, _: &str) -> ExplorerResult<SearchResult> {
        unimplemented!("not used by the tracer")
    }
    fn subscribe(&self) -> broadcast::Receiver<ChainEvent> {
        unimplemented!("not used by the tracer")
    }
    async fn health(&self) -> Health {
        unimplemented!("not used by the tracer")
    }
}

#[tokio::test]
async fn explorer_source_traces_through_an_explorer() {
    let mut chain = Chain::new();
    let cb = chain.coinbase(&[out(1_000_000, "fund")]);
    let root = chain.spend(&[(cb, 0)], &[out(900_000, "pay")]);
    let child = chain.spend(&[(root, 0)], &[out(800_000, "next")]);
    let explorer = Arc::new(MockExplorer(chain.source()));
    let source = Arc::new(ExplorerSource::new(explorer));
    let rx = start_trace(source, TraceParams::new(root))
        .await
        .expect("starts");
    let trace = collect(rx).await;
    assert!(trace.done);
    assert!(trace.find_tx(child).is_some());
    assert_eq!(trace.edges.len(), 2);
}

#[tokio::test]
async fn explorer_source_passes_errors_through() {
    let explorer = Arc::new(MockExplorer(Chain::new().source()));
    let source = ExplorerSource::new(explorer);
    let unknown: Txid = "ab".repeat(32).parse().expect("txid");
    assert!(matches!(
        source.tx(unknown).await,
        Err(ExplorerError::NotFound(_))
    ));
    assert!(matches!(
        source.outspends(unknown).await,
        Err(ExplorerError::NotFound(_))
    ));
}
