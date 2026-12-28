//! One analysis: the address's newest transactions, then the walk from them.

use super::Answer;
use crate::cache::Entry;
use crate::state::render_json;
use abyss_core::api::{AddressTxs, ExposureDirection, Label};
use abyss_core::{Explorer, ExplorerError, Freshness, Txid};
use abyss_labels::LabelIndex;
use abyss_trace::exposure::{analyze_exposure, ExposureLabels, ExposureRequest};
use abyss_trace::ExplorerSource;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// How long an analysis waits for the address history to be read completely.
const HISTORY_WAIT: Duration = Duration::from_secs(30);
/// Pause between two looks at an incomplete history.
const HISTORY_POLL: Duration = Duration::from_secs(1);

/// What one request asks.
#[derive(Debug, Clone)]
pub(super) struct Question {
    /// Canonical spelling.
    pub address: String,
    pub direction: ExposureDirection,
    pub depth: u8,
    pub txs: u32,
}

/// One label index, kept for a whole walk.
struct Pinned(Arc<LabelIndex>);

impl ExposureLabels for Pinned {
    fn label(&self, address: &str) -> Option<Label> {
        // `sort_labels` order: the first is the most severe.
        self.0.labels_for_address(address).into_iter().next()
    }
}

/// The first history page, asked again until the scan is complete or [`HISTORY_WAIT`] passed.
pub(super) async fn history<E: Explorer>(
    explorer: Arc<E>,
    question: Question,
) -> Result<AddressTxs, ExplorerError> {
    let deadline = Instant::now() + HISTORY_WAIT;
    loop {
        let page = explorer
            .address_txs(&question.address, None, question.txs)
            .await?
            .value;
        if page.scan.complete || Instant::now() >= deadline {
            return Ok(page);
        }
        tokio::time::sleep(HISTORY_POLL).await;
    }
}

/// The starting transactions of an analysis.
#[derive(Debug, PartialEq, Eq)]
struct Roots {
    txids: Vec<Txid>,
    /// They are all of the address's confirmed transactions.
    all_txs: bool,
    /// The history was read completely, so they are the newest.
    newest: bool,
}

fn roots(page: &AddressTxs, wanted: u32) -> Roots {
    let confirmed: Vec<Txid> = page
        .txs
        .iter()
        .filter(|t| t.height.is_some())
        .map(|t| t.txid)
        .collect();
    let wanted = wanted as usize;
    let newest = page.scan.complete;
    Roots {
        all_txs: newest && page.next_before.is_none() && confirmed.len() <= wanted,
        txids: confirmed.into_iter().take(wanted).collect(),
        newest,
    }
}

/// Walk from the history's transactions and render the answer.
pub(super) async fn analyse<E: Explorer>(
    explorer: Arc<E>,
    index: Arc<LabelIndex>,
    question: Question,
    history: Result<AddressTxs, ExplorerError>,
) -> Result<Answer, ExplorerError> {
    let roots = roots(&history?, question.txs);
    let request = ExposureRequest::new(
        question.address,
        question.direction,
        question.depth,
        roots.txids,
        roots.all_txs,
        explorer.tip().value.height,
    );
    let source = Arc::new(ExplorerSource::new(explorer));
    let mut answer = analyze_exposure(source, Arc::new(Pinned(index)), request).await?;
    answer.complete &= roots.newest;
    let rendered = render_json(&answer, Freshness::UntilNextBlock)?;
    Ok(Answer {
        entry: Arc::new(Entry::new(rendered, 0)),
        complete: answer.complete,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use abyss_core::api::{AddressTx, ScanState};

    fn page(heights: &[Option<u32>], complete: bool, next_before: Option<u32>) -> AddressTxs {
        let row = |(i, height): (usize, &Option<u32>)| AddressTx {
            txid: format!("{i:064x}").parse().expect("txid"),
            height: *height,
            time: None,
            delta: 1,
        };
        AddressTxs {
            txs: heights.iter().enumerate().map(row).collect(),
            next_before,
            scan: ScanState {
                complete,
                scanned_heights: 0,
                total_heights: 0,
                as_of_height: 0,
            },
        }
    }

    #[test]
    fn mempool_rows_are_not_starting_points() {
        let found = roots(&page(&[None, Some(9), Some(8)], true, None), 2);
        assert_eq!(found.txids.len(), 2);
        assert!(found.all_txs && found.newest);
    }

    #[test]
    fn older_rows_or_pages_mean_not_all_transactions() {
        assert!(!roots(&page(&[Some(9), Some(8)], true, None), 1).all_txs);
        assert!(!roots(&page(&[Some(9)], true, Some(9)), 5).all_txs);
    }

    #[test]
    fn an_unfinished_scan_is_neither_all_nor_surely_the_newest() {
        let found = roots(&page(&[Some(9)], false, None), 5);
        assert!(!found.all_txs && !found.newest);
    }
}
