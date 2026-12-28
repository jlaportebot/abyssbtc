//! Resolving one block: the fee and prevouts of every transaction, from the node's REST
//! interface (`spenttxouts` beside the raw block) or, without a usable answer from it, from
//! `getblock <hash> 3`. Only the latter tells the heights of the spent outputs, so only it makes
//! a profile as well.

use crate::blocks::{block_record, build_bundle, Bundle, Resolved};
use crate::core::Core;
use crate::error::SourceError;
use crate::phases::{timed, Phase};
use crate::sources::ResolvedTx;
use crate::spent::resolved_from_spent;
use abyss_core::profile::BlockProfile;
use abyss_core::{BlockHash, ExplorerError, Txid};
use abyss_store::{BlockRecord, Prevout, TxRecord, TxRow};
use bytes::Bytes;
use std::sync::Arc;
use tokio::sync::OwnedSemaphorePermit;

/// The first answer about a block's transactions.
enum Answer {
    /// The spent outputs of the REST interface, still to be matched with the raw block.
    Spent(Vec<Vec<Prevout>>),
    V3(V3),
}

/// `getblock 3`, with the gate it was made behind: held until the result is stored, so that a
/// profile request queued behind it finds the profile.
struct V3 {
    resolved: Vec<ResolvedTx>,
    permit: OwnedSemaphorePermit,
}

/// What a resolved block is built from.
struct Facts {
    resolved: Vec<ResolvedTx>,
    raw: Bytes,
    v3_permit: Option<OwnedSemaphorePermit>,
}

/// What became of the profile of a resolved block.
enum Profiled {
    Made(Box<BlockProfile>),
    /// The node's answer lacks what a profile needs.
    Incomplete,
    /// The source does not tell what a profile needs.
    NotTried,
}

/// A resolved block, ready to be stored.
struct Built {
    bundle: Bundle,
    profile: Profiled,
    v3_permit: Option<OwnedSemaphorePermit>,
}

impl Core {
    /// Resolve every transaction of a block (fees, prevouts) and persist the bundle.
    ///
    /// The resolution, the raw-block fetch and the block-info summary run concurrently; every
    /// sub-step records its own phase.
    pub(crate) async fn resolve_block(
        self: &Arc<Self>,
        height: u32,
        hash: BlockHash,
    ) -> Result<Resolved, ExplorerError> {
        let _permit = Arc::clone(&self.resolve_gate)
            .acquire_owned()
            .await
            .map_err(|_| ExplorerError::Upstream("engine stopped".into()))?;
        timed(
            &self.phases,
            Phase::BlockResolve,
            self.finish_resolve_block(height, hash),
        )
        .await
    }

    /// The spent outputs from the REST interface; `None` when it is off or gave no answer, which
    /// is noted.
    async fn ask_rest(&self, hash: BlockHash) -> Option<Vec<Vec<Prevout>>> {
        if !self.rest.should_ask() {
            return None;
        }
        let spent = timed(
            &self.phases,
            Phase::BlockResolveRest,
            self.up.stats.block_spent(&hash),
        );
        match spent.await {
            Ok(Some(spent)) => return Some(spent),
            Ok(None) => self.rest.refused(),
            Err(e @ SourceError::NotFound(_)) => self.rest.missing(hash, &e.to_string()),
            Err(e) => self.rest.failed(hash, &e.to_string()),
        }
        None
    }

    /// `getblock <hash> 3`, one at a time.
    async fn resolve_v3(&self, hash: BlockHash) -> Result<V3, ExplorerError> {
        let permit = Arc::clone(&self.v3_gate)
            .acquire_owned()
            .await
            .map_err(|_| ExplorerError::Upstream("engine stopped".into()))?;
        let v3 = async { Ok::<_, ExplorerError>(self.up.stats.block_resolved(&hash).await?) };
        let resolved = timed(&self.phases, Phase::BlockResolveV3, v3).await?;
        Ok(V3 { resolved, permit })
    }

    async fn first_answer(&self, hash: BlockHash) -> Result<Answer, ExplorerError> {
        match self.ask_rest(hash).await {
            Some(spent) => Ok(Answer::Spent(spent)),
            None => Ok(Answer::V3(self.resolve_v3(hash).await?)),
        }
    }

    /// The facts of a block and its raw bytes, fetched side by side. A REST answer that does not
    /// fit the raw block is replaced by `getblock 3`.
    async fn facts(self: &Arc<Self>, height: u32, hash: BlockHash) -> Result<Facts, ExplorerError> {
        let (answer, raw) = tokio::try_join!(
            self.first_answer(hash),
            timed(&self.phases, Phase::BlockRaw, self.blocks.get(&hash)),
        )?;
        let v3 = match answer {
            Answer::V3(v3) => v3,
            Answer::Spent(spent) => match self.matched(raw.clone(), height, spent).await? {
                Ok(resolved) => {
                    self.rest.answered();
                    return Ok(Facts {
                        resolved,
                        raw,
                        v3_permit: None,
                    });
                }
                Err(e) => {
                    self.rest.failed(hash, &e.to_string());
                    self.resolve_v3(hash).await?
                }
            },
        };
        Ok(Facts {
            resolved: v3.resolved,
            raw,
            v3_permit: Some(v3.permit),
        })
    }

    /// The REST answer matched with the raw block, off the async workers. The inner error says
    /// why it does not fit.
    async fn matched(
        self: &Arc<Self>,
        raw: Bytes,
        height: u32,
        spent: Vec<Vec<Prevout>>,
    ) -> Result<Result<Vec<ResolvedTx>, ExplorerError>, ExplorerError> {
        self.blocking(move || resolved_from_spent(&raw, height, spent))
            .await
    }

    /// Fetch the facts and the block info side by side, then build and persist the bundle.
    async fn finish_resolve_block(
        self: &Arc<Self>,
        height: u32,
        hash: BlockHash,
    ) -> Result<Resolved, ExplorerError> {
        let (facts, info) = tokio::try_join!(
            self.facts(height, hash),
            timed(
                &self.phases,
                Phase::BlockInfo,
                self.block_info(height, hash)
            ),
        )?;
        let record = block_record(height, self.median_time_at(height), &info);
        let built = self.build_resolved(height, record, facts).await?;
        let (record, rows, txs, spent_scripts) = built.bundle;
        let is_exact = record.stats.as_ref().is_some_and(|s| s.exact);
        let _gate = self.chain_write_gate.lock().await;
        if self.headers.hash_at(height) != Some(hash) {
            return Err(ExplorerError::Upstream(format!(
                "block {hash} left the best chain"
            )));
        }
        self.persist_resolved(hash, record.clone(), (rows, txs), built.profile)
            .await?;
        drop(built.v3_permit);
        if is_exact {
            self.refresh_summary_cache(hash, &record).await;
        }
        Ok(Resolved { spent_scripts })
    }

    /// The records of a resolved block and its profile, built off the async workers.
    async fn build_resolved(
        self: &Arc<Self>,
        height: u32,
        record: BlockRecord,
        facts: Facts,
    ) -> Result<Built, ExplorerError> {
        let core = Arc::clone(self);
        timed(
            &self.phases,
            Phase::BlockResolveBuild,
            self.blocking(move || core.built(height, record, facts)),
        )
        .await?
    }

    fn built(
        &self,
        height: u32,
        record: BlockRecord,
        facts: Facts,
    ) -> Result<Built, ExplorerError> {
        let Facts {
            resolved,
            raw,
            v3_permit,
        } = facts;
        let bundle = build_bundle(&raw, height, record, &resolved)?;
        let profile = match v3_permit {
            None => Profiled::NotTried,
            Some(_) => self
                .profile_from(height, &raw, &resolved)
                .map_or(Profiled::Incomplete, |p| Profiled::Made(Box::new(p))),
        };
        Ok(Built {
            bundle,
            profile,
            v3_permit,
        })
    }

    /// Write a resolved block and its profile in one batch, then index the profile. Callers hold
    /// `chain_write_gate`.
    async fn persist_resolved(
        &self,
        hash: BlockHash,
        record: BlockRecord,
        (rows, txs): (Vec<TxRow>, Vec<(Txid, TxRecord)>),
        profile: Profiled,
    ) -> Result<(), ExplorerError> {
        let stored = match &profile {
            Profiled::Made(profile) => Some(BlockProfile::clone(profile)),
            Profiled::Incomplete | Profiled::NotTried => None,
        };
        timed(
            &self.phases,
            Phase::BlockResolvePersist,
            self.store_call(move |s| {
                s.put_block_bundle_profiled(&hash, &record, &rows, &txs, stored.as_ref())
            }),
        )
        .await?;
        match profile {
            Profiled::Made(profile) => self.note_profile(*profile),
            Profiled::Incomplete => self.profile_failures.lasting(hash),
            Profiled::NotTried => {}
        }
        Ok(())
    }
}
