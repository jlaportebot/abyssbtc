//! Where the tracer gets transactions from.

use abyss_core::api::{Outspend, TxDetail};
use abyss_core::{Explorer, ExplorerError, Txid};
use std::future::Future;
use std::sync::Arc;

/// The two queries a trace needs.
pub trait TraceSource: Send + Sync + 'static {
    /// Full transaction with resolved prevouts (inputs carry txid/vout/value/address/script_type).
    fn tx(&self, txid: Txid) -> impl Future<Output = Result<Arc<TxDetail>, ExplorerError>> + Send;

    /// One element per output: who spent it (txid, vin, height) or `spent: false`.
    fn outspends(
        &self,
        txid: Txid,
    ) -> impl Future<Output = Result<Arc<[Outspend]>, ExplorerError>> + Send;
}

/// Adapter: any [`Explorer`] is a trace source.
pub struct ExplorerSource<E> {
    explorer: Arc<E>,
}

impl<E> ExplorerSource<E> {
    /// Wrap a shared explorer.
    #[must_use]
    pub fn new(explorer: Arc<E>) -> Self {
        Self { explorer }
    }
}

impl<E: Explorer> TraceSource for ExplorerSource<E> {
    fn tx(&self, txid: Txid) -> impl Future<Output = Result<Arc<TxDetail>, ExplorerError>> + Send {
        let explorer = Arc::clone(&self.explorer);
        async move { explorer.tx(txid).await.map(|fresh| Arc::new(fresh.value)) }
    }

    fn outspends(
        &self,
        txid: Txid,
    ) -> impl Future<Output = Result<Arc<[Outspend]>, ExplorerError>> + Send {
        let explorer = Arc::clone(&self.explorer);
        async move {
            explorer
                .tx_outspends(txid)
                .await
                .map(|fresh| Arc::from(fresh.value))
        }
    }
}
