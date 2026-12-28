//! `Explorer::tx_replacements` and `Explorer::replacements`: the record as the API shows it,
//! with what became of each version computed now.

use crate::core::Core;
use crate::error::SourceError;
use crate::freshness::MEMPOOL_MAX_AGE;
use crate::mempool::replacements::{Replacement, Version, VersionFacts};
use crate::mempool_feed::now_secs;
use abyss_core::fee::fee_rate;
use abyss_core::unconfirmed::{
    ReplacementEvent, ReplacementList, TxReplacements, TxVersion, VersionState,
};
use abyss_core::{ExplorerError, Fresh, Freshness, Txid};
use futures_util::stream::{self, StreamExt};
use rustc_hash::FxHashMap;
use std::collections::BTreeSet;

/// Versions whose whereabouts are looked up at once.
const STATE_LOOKUPS: usize = 4;

/// Where a version is now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Pool,
    Mined,
    Nowhere,
}

fn wire(version: &Version, places: &FxHashMap<Txid, Place>) -> TxVersion {
    let facts = version.facts;
    let state = match places.get(&facts.txid) {
        Some(Place::Pool) => VersionState::Pool,
        Some(Place::Mined) => VersionState::Mined,
        _ if version.replaced_by.is_some() => VersionState::Replaced,
        _ => VersionState::Gone,
    };
    TxVersion {
        txid: facts.txid,
        fee: facts.fee,
        vsize: facts.vsize,
        fee_rate: facts.fee.map(|fee| fee_rate(fee, u64::from(facts.vsize))),
        value_out: facts.value_out,
        first_seen: facts.first_seen,
        replaced_at: version.replaced_at,
        replaced_by: version.replaced_by,
        evicted_with: version.evicted_with,
        signalled: facts.signalled,
        state,
    }
}

/// One edge as the two versions it joins. `later` is what became of the new side since.
struct Event {
    at: u32,
    old: Version,
    new: Version,
}

fn event(edge: &Replacement, later: Option<Version>) -> Event {
    let old = Version {
        facts: edge.old,
        replaced_at: Some(edge.at),
        replaced_by: Some(edge.new.txid),
        evicted_with: edge.evicted_with,
    };
    let plain = |facts: VersionFacts| Version {
        facts,
        replaced_at: None,
        replaced_by: None,
        evicted_with: None,
    };
    Event {
        at: edge.at,
        old,
        new: later.unwrap_or_else(|| plain(edge.new)),
    }
}

impl Core {
    /// The versions of the payment `txid` belongs to.
    pub(crate) async fn tx_replacements_query(&self, txid: Txid) -> Fresh<TxReplacements> {
        let lineage = self.replaced.lock().record.versions(&txid);
        let places = self
            .places(lineage.versions.iter().map(|v| v.facts.txid))
            .await;
        let answer = TxReplacements {
            replaced_by: lineage.replaced_by,
            current: lineage.current,
            versions: lineage.versions.iter().map(|v| wire(v, &places)).collect(),
        };
        Fresh::new(answer, Freshness::MaxAge(MEMPOOL_MAX_AGE))
    }

    /// The newest `limit` replacements.
    pub(crate) async fn replacements_query(&self, limit: u32) -> Fresh<ReplacementList> {
        let (events, since) = {
            let recorder = self.replaced.lock();
            let events: Vec<Event> = recorder
                .record
                .newest(limit as usize)
                .map(|edge| event(edge, recorder.record.version_of(&edge.new.txid)))
                .collect();
            (events, recorder.since(now_secs()))
        };
        let txids = events
            .iter()
            .flat_map(|e| [e.old.facts.txid, e.new.facts.txid]);
        let places = self.places(txids).await;
        let replacements = events
            .iter()
            .map(|e| ReplacementEvent {
                at: e.at,
                old: wire(&e.old, &places),
                new: wire(&e.new, &places),
            })
            .collect();
        let list = ReplacementList {
            replacements,
            since,
        };
        Fresh::new(list, Freshness::MaxAge(MEMPOOL_MAX_AGE))
    }

    async fn places(&self, txids: impl Iterator<Item = Txid>) -> FxHashMap<Txid, Place> {
        let distinct: BTreeSet<Txid> = txids.collect();
        let mut places = FxHashMap::default();
        let mut unmemoized = Vec::new();
        for txid in distinct {
            match self.fast_place(txid) {
                Some(place) => drop(places.insert(txid, place)),
                None => unmemoized.push(txid),
            }
        }
        let mut misses = Vec::new();
        let checks: Vec<_> = unmemoized
            .into_iter()
            .map(|t| self.store_place(t))
            .collect();
        let checked: Vec<_> = stream::iter(checks)
            .buffer_unordered(STATE_LOOKUPS)
            .collect()
            .await;
        for (txid, found) in checked {
            match found {
                Some(place) => drop(places.insert(txid, place)),
                None => misses.push(txid),
            }
        }
        if !misses.is_empty() {
            self.index_places(misses, &mut places).await;
        }
        places
    }

    /// Pool or memoized chain status, without touching RocksDB or upstream.
    fn fast_place(&self, txid: Txid) -> Option<Place> {
        if self.mempool.contains(&txid) {
            return Some(Place::Pool);
        }
        let recorder = self.replaced.lock();
        let seen = recorder.mined_in(&txid);
        if seen.is_some_and(|(height, hash)| self.headers.hash_at(height) == Some(hash)) {
            return Some(Place::Mined);
        }
        recorder.is_absent(&txid).then_some(Place::Nowhere)
    }

    /// Check Abyss' own store; memoize confirmed hits so future queries stay in memory.
    async fn store_place(&self, txid: Txid) -> (Txid, Option<Place>) {
        let stored = match self.store_call(move |s| s.get_tx(&txid)).await {
            Ok(stored) => stored,
            Err(e) => {
                tracing::debug!(%txid, error = %e, "could not read stored tx for replacement");
                return (txid, None);
            }
        };
        let Some(conf) = stored.and_then(|r| r.confirmation) else {
            return (txid, None);
        };
        let Some(hash) = self.headers.hash_at(conf.height) else {
            return (txid, None);
        };
        self.replaced.lock().note_mined(txid, conf.height, hash);
        (txid, Some(Place::Mined))
    }

    /// Hoist index readiness and tip hash once, then check remaining misses concurrently.
    async fn index_places(&self, misses: Vec<Txid>, places: &mut FxHashMap<Txid, Place>) {
        if let Err(e) = self.up.index.wait_ready(self.cfg.electrs_wait()).await {
            tracing::debug!(error = %e, "electrs index not ready for replacement state");
            places.extend(misses.into_iter().map(|t| (t, Place::Nowhere)));
            return;
        }
        let tip = self.headers.tip();
        let index_at_tip = match self.up.index.tip_hash().await {
            Ok(index_tip) => index_tip == Some(tip.hash),
            Err(e) => {
                tracing::debug!(error = %e, "could not read electrs tip for replacement state");
                places.extend(misses.into_iter().map(|t| (t, Place::Nowhere)));
                return;
            }
        };
        let lookups: Vec<_> = misses
            .into_iter()
            .map(|t| self.index_place_one(t, (tip.height, index_at_tip)))
            .collect();
        let resolved: Vec<_> = stream::iter(lookups)
            .buffer_unordered(STATE_LOOKUPS)
            .collect()
            .await;
        places.extend(resolved);
    }

    async fn index_place_one(&self, txid: Txid, tip: (u32, bool)) -> (Txid, Place) {
        let mined = self
            .find_in_index(txid, tip.0, tip.1)
            .await
            .unwrap_or_else(|e| {
                tracing::debug!(%txid, error = %e, "could not tell whether a version is mined");
                false
            });
        (txid, if mined { Place::Mined } else { Place::Nowhere })
    }

    /// Ask the index and the node. Only a sure "no" is remembered: from an index that has
    /// reached our tip, with the node denying every block the index named.
    async fn find_in_index(
        &self,
        txid: Txid,
        tip_height: u32,
        mut sure: bool,
    ) -> Result<bool, ExplorerError> {
        for height in self.up.index.txid_heights(&txid).await? {
            let Some(hash) = self
                .headers
                .hash_at(height.0)
                .filter(|_| height.0 <= tip_height)
            else {
                sure = false;
                continue;
            };
            // The index keys on a prefix of the txid: the node confirms the block holds it.
            match self.up.txs.tx_facts(&txid, Some(&hash)).await {
                Ok(_) => {
                    self.replaced.lock().note_mined(txid, height.0, hash);
                    return Ok(true);
                }
                Err(SourceError::NotFound(_)) => {}
                Err(e) => {
                    tracing::debug!(%txid, error = %e, "could not check a block for a version");
                    sure = false;
                }
            }
        }
        if sure {
            self.replaced.lock().note_absent(txid);
        }
        Ok(false)
    }
}
