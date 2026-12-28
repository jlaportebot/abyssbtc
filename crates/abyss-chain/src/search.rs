//! Free-form search: height, block hash, txid or address.

use crate::core::Core;
use abyss_core::api::{SearchKind, SearchResult};
use abyss_core::script::script_of;
use abyss_core::{BlockHash, ExplorerError, Fresh, Freshness, Txid};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

const MAX_HEIGHT_DIGITS: usize = 10;
const HASH_HEX_LEN: usize = 64;
/// How long a txid lookup may spend verifying a candidate before the search gives up.
const TX_LOOKUP_BUDGET: Duration = Duration::from_secs(4);

fn found(kind: SearchKind, id: String, freshness: Freshness) -> Fresh<SearchResult> {
    Fresh::new(SearchResult { kind, id: Some(id) }, freshness)
}

fn nothing() -> Fresh<SearchResult> {
    Fresh::new(
        SearchResult {
            kind: SearchKind::None,
            id: None,
        },
        Freshness::UntilNextBlock,
    )
}

impl Core {
    /// `Explorer::search`.
    pub(crate) async fn search_query(
        self: &Arc<Self>,
        query: &str,
    ) -> Result<Fresh<SearchResult>, ExplorerError> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(nothing());
        }
        if q.len() <= MAX_HEIGHT_DIGITS && q.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(self.search_height(q));
        }
        if q.len() == HASH_HEX_LEN && q.bytes().all(|b| b.is_ascii_hexdigit()) {
            return self.search_hash(q).await;
        }
        let kind = script_of(q).is_ok();
        Ok(if kind {
            found(SearchKind::Address, q.to_owned(), Freshness::Immutable)
        } else {
            nothing()
        })
    }

    fn search_height(&self, digits: &str) -> Fresh<SearchResult> {
        let hash = digits
            .parse::<u32>()
            .ok()
            .and_then(|h| self.headers.hash_at(h));
        hash.map_or_else(nothing, |h| {
            found(SearchKind::Block, h.to_string(), Freshness::UntilNextBlock)
        })
    }

    async fn search_hash(
        self: &Arc<Self>,
        hex: &str,
    ) -> Result<Fresh<SearchResult>, ExplorerError> {
        if let Some(block) = BlockHash::from_str(hex)
            .ok()
            .filter(|h| self.headers.height_of(h).is_some())
        {
            return Ok(found(
                SearchKind::Block,
                block.to_string(),
                Freshness::UntilNextBlock,
            ));
        }
        let Ok(txid) = Txid::from_str(hex) else {
            return Ok(nothing());
        };
        match tokio::time::timeout(TX_LOOKUP_BUDGET, self.resolve_tx(&txid)).await {
            Ok(Ok(_)) => Ok(found(
                SearchKind::Tx,
                txid.to_string(),
                Freshness::UntilNextBlock,
            )),
            Ok(Err(ExplorerError::NotFound(_))) | Err(_) => Ok(nothing()),
            Ok(Err(e)) => Err(e),
        }
    }
}
