//! `Explorer::wallet`: discovery, the histories of what it found, and the sums.

use super::answer::{assemble, History, WalletHead};
use super::discover::{Found, Keys, Lookups};
use crate::address::{AddrJob, AddrView, Phase, Target};
use crate::core::Core;
use crate::freshness::MEMPOOL_MAX_AGE;
use abyss_core::api::{ScanState, Wallet, WalletChain};
use abyss_core::wallet::gap::GapScan;
use abyss_core::wallet::key::{Chain, WalletScript};
use abyss_core::wallet::query::{ScriptFrom, WalletQuery};
use abyss_core::{BlockHash, ExplorerError, Fresh, Freshness};
use rustc_hash::FxHashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// How long one request waits for the address histories, all of them together.
pub(crate) const WALLET_BUDGET: Duration = Duration::from_secs(6);

/// How long discovery may take. With [`WALLET_BUDGET`] after it, a request ends well before the
/// server's own timeout of 30 s.
const DISCOVERY_BUDGET: Duration = Duration::from_secs(18);

/// The scan state of an address that has no history to read.
fn nothing_to_read(height: u32) -> ScanState {
    ScanState {
        complete: true,
        scanned_heights: 0,
        total_heights: 0,
        as_of_height: height,
    }
}

/// What discovery found.
struct Discovered {
    script: WalletScript,
    script_from: ScriptFrom,
    other_scripts: Vec<WalletScript>,
    scan: GapScan,
    found: Vec<Found>,
}

impl Core {
    pub(crate) async fn wallet_query(
        self: &Arc<Self>,
        query: WalletQuery,
    ) -> Result<Fresh<Wallet>, ExplorerError> {
        let height = self.balance_height(query.at)?;
        let (hash, time) = self.block_at(height)?;
        let tip = self.headers.tip().hash;
        let keys = Keys::of(&query.key)?;
        let lookups = Lookups::new(height, tip);
        let discovered = self.addresses_of(&query, &keys, lookups);
        let discovered = tokio::time::timeout(DISCOVERY_BUDGET, discovered)
            .await
            .map_err(|_| {
                ExplorerError::TooBusy("the index is slow to answer; ask again".into())
            })??;
        let Discovered {
            script,
            script_from,
            other_scripts,
            scan,
            mut found,
        } = discovered;
        tracing::debug!(used = found.len(), "wallet discovered");
        self.read_histories(&mut found, tip).await?;
        self.still_on_chain(height, hash)?;
        let head = WalletHead {
            script,
            script_from,
            other_scripts,
            ..self.head_of(&query, height, (hash, time))
        };
        let chains = chains_of(&keys, script, &scan)?;
        let wallet = self.assemble_wallet(head, chains, found).await?;
        Ok(Fresh::new(wallet, Freshness::MaxAge(MEMPOOL_MAX_AGE)))
    }

    /// Snapshot the header times touched by `found` and assemble the wallet off async workers.
    async fn assemble_wallet(
        &self,
        head: WalletHead,
        chains: Vec<WalletChain>,
        found: Vec<Found>,
    ) -> Result<Wallet, ExplorerError> {
        let times = self.header_times_for(&found, head.height);
        self.blocking(move || {
            let list = histories(&found, head.height);
            assemble(head, chains, &list, |h| times.get(&h).copied().unwrap_or(0))
        })
        .await
    }

    fn header_times_for(&self, found: &[Found], height: u32) -> FxHashMap<u32, u32> {
        let mut times = FxHashMap::default();
        for item in found {
            let Some(view) = &item.usage.view else {
                continue;
            };
            let end = view.entries.partition_point(|e| e.height <= height);
            for entry in &view.entries[..end] {
                times.entry(entry.height).or_insert_with(|| {
                    self.headers
                        .entry(entry.height)
                        .map_or(0, |e| e.header.time)
                });
            }
        }
        times
    }

    /// The head of the answer, but for the script type and where it came from.
    fn head_of(&self, query: &WalletQuery, height: u32, block: (BlockHash, u32)) -> WalletHead {
        WalletHead {
            script: WalletScript::P2wpkh,
            script_from: ScriptFrom::History,
            other_scripts: Vec::new(),
            fingerprint: query.key.fingerprint(),
            depth: query.key.depth(),
            gap: query.gap,
            height,
            hash: block.0,
            time: block.1,
            tip: self.headers.tip().height,
        }
    }

    /// The script type and every used address of it.
    async fn addresses_of(
        self: &Arc<Self>,
        query: &WalletQuery,
        keys: &Keys,
        mut lookups: Lookups,
    ) -> Result<Discovered, ExplorerError> {
        let (script, script_from, other_scripts) = match query.script {
            Some((script, from)) => (script, from, Vec::new()),
            None => {
                let by_history = self.script_by_history(keys, query.gap, &mut lookups);
                let (script, others) = by_history.await?;
                (script, ScriptFrom::History, others)
            }
        };
        let (scan, found) = self.discover(keys, script, query.gap, &mut lookups).await?;
        Ok(Discovered {
            script,
            script_from,
            other_scripts,
            scan,
            found,
        })
    }

    /// The histories belong to one chain only if the block asked for is still on it.
    fn still_on_chain(&self, height: u32, hash: BlockHash) -> Result<(), ExplorerError> {
        if self.block_at(height)?.0 == hash {
            return Ok(());
        }
        Err(ExplorerError::Upstream(
            "the chain reorganized while the wallet was read; ask again".into(),
        ))
    }

    fn block_at(&self, height: u32) -> Result<(BlockHash, u32), ExplorerError> {
        let block = self
            .headers
            .entry(height)
            .ok_or_else(|| ExplorerError::BadRequest("height above the tip".into()))?;
        Ok((block.hash, block.header.time))
    }

    /// Scan, together, the used addresses whose history is not at hand, waiting at most
    /// [`WALLET_BUDGET`] for all of them. What is not read by then is read on.
    async fn read_histories(
        self: &Arc<Self>,
        found: &mut [Found],
        tip: BlockHash,
    ) -> Result<(), ExplorerError> {
        let mut unread: Vec<&mut Found> = found
            .iter_mut()
            .filter(|f| !f.usage.pending && f.usage.view.is_none())
            .collect();
        let targets: Vec<Target> = unread.iter().map(|f| f.target.clone()).collect();
        let joined = self.start_or_join_all(&targets);
        let deadline = Instant::now() + WALLET_BUDGET;
        for (job, _) in &joined {
            ended(job, deadline).await;
        }
        for (found, (job, _subscription)) in unread.iter_mut().zip(&joined) {
            found.usage.view = Some(self.view_of(job, tip)?);
        }
        Ok(())
    }

    /// The history of a job as it stands.
    fn view_of(&self, job: &AddrJob, tip: BlockHash) -> Result<Arc<AddrView>, ExplorerError> {
        let phase = job.current().phase;
        let view = job.view();
        match phase {
            Phase::Failed(e) if view.entries.is_empty() && view.outpoints.is_empty() => Err(e),
            Phase::Done => Ok(self.keep_view(job.target.sh, tip, view)),
            _ => Ok(Arc::new(view)),
        }
    }
}

/// Wait until `job` is no longer running, or until `deadline`.
async fn ended(job: &AddrJob, deadline: Instant) {
    let mut status = job.status.subscribe();
    let over = status.wait_for(|s| !matches!(s.phase, Phase::Running));
    // Too late, or the job is gone: either way its view is what there is.
    let _ = tokio::time::timeout_at(deadline, over).await;
}

fn histories(found: &[Found], height: u32) -> Vec<History<'_>> {
    found
        .iter()
        .map(|f| {
            let view = f.usage.view.as_deref();
            History {
                chain: f.chain,
                index: f.index,
                address: f.target.address.clone(),
                pending: f.usage.pending,
                scan: view.map_or_else(|| nothing_to_read(height), scan_of),
                entries: view.map_or(&[], |v| &v.entries),
            }
        })
        .collect()
}

fn scan_of(view: &AddrView) -> ScanState {
    crate::address::scan_state(&view.scan)
}

/// Both chains, receive first, each with the address after its last used one.
fn chains_of(
    keys: &Keys,
    script: WalletScript,
    scan: &GapScan,
) -> Result<Vec<WalletChain>, ExplorerError> {
    Chain::BOTH
        .into_iter()
        .map(|chain| {
            let progress = scan.chain(chain);
            let next = keys
                .target(script, chain, progress.next_unused())
                .ok_or_else(|| ExplorerError::BadRequest("the key has no such child".into()))?;
            Ok(WalletChain {
                chain,
                used: progress.used,
                last_used: progress.last_used,
                scanned: progress.scanned,
                next_unused: progress.next_unused(),
                next_address: next.address,
            })
        })
        .collect()
}
