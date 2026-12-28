//! Which addresses of a key are used: the gap limit over the store, the index and the pool.

use crate::address::{AddrView, Target};
use crate::core::Core;
use abyss_core::script::address_of;
use abyss_core::wallet::gap::{GapScan, MAX_USED_ADDRESSES};
use abyss_core::wallet::key::{Chain, ChainKey, WalletKey, WalletScript};
use abyss_core::{BlockHash, ExplorerError, ScriptHash};
use abyss_store::AddressRecord;
use rustc_hash::FxHashMap;
use std::sync::Arc;

/// What is known of one used address.
#[derive(Clone)]
pub(super) struct Usage {
    /// Only a pool transaction pays it: there is no history to read.
    pub pending: bool,
    /// Its history, if it is complete up to the height asked for; else it has to be scanned.
    pub view: Option<Arc<AddrView>>,
}

/// One used address.
pub(super) struct Found {
    pub chain: Chain,
    pub index: u32,
    pub target: Target,
    pub usage: Usage,
}

/// The lookups of one request. A script is asked about once.
pub(super) struct Lookups {
    pub height: u32,
    pub tip: BlockHash,
    seen: FxHashMap<ScriptHash, Option<Usage>>,
}

impl Lookups {
    pub(super) fn new(height: u32, tip: BlockHash) -> Self {
        Self {
            height,
            tip,
            seen: FxHashMap::default(),
        }
    }
}

/// The chain keys of one account, derived once.
#[derive(Clone)]
pub(super) struct Keys([ChainKey; 2]);

impl Keys {
    pub(super) fn of(key: &WalletKey) -> Result<Self, ExplorerError> {
        let chain_key = |chain| {
            key.chain_key(chain)
                .map_err(|e| ExplorerError::BadRequest(e.to_string()))
        };
        Ok(Self([
            chain_key(Chain::Receive)?,
            chain_key(Chain::Change)?,
        ]))
    }

    /// The address at `index` of `chain`; `None` for an index no public key can derive.
    pub(super) fn target(&self, script: WalletScript, chain: Chain, index: u32) -> Option<Target> {
        let script = self.0[chain as usize].script_pubkey(script, index)?;
        let address = address_of(script.as_bytes())?;
        let sh = ScriptHash::of(script.as_bytes());
        Some(Target {
            address,
            script,
            sh,
        })
    }
}

/// An address to derive.
type Place = (WalletScript, Chain, u32);

impl Core {
    /// The type among the four whose first `gap` receive addresses are used most, and the
    /// others that are used at all.
    pub(super) async fn script_by_history(
        self: &Arc<Self>,
        keys: &Keys,
        gap: u32,
        lookups: &mut Lookups,
    ) -> Result<(WalletScript, Vec<WalletScript>), ExplorerError> {
        let places: Vec<Place> = WalletScript::BY_PREFERENCE
            .iter()
            .flat_map(|s| (0..gap).map(move |i| (*s, Chain::Receive, i)))
            .collect();
        let targets = self.derive(keys, places.clone()).await?;
        let usage = self.usage_of(&targets, lookups).await?;
        let used_of = |script: WalletScript| {
            let hits = places.iter().zip(&usage);
            hits.filter(|((s, ..), u)| *s == script && u.is_some())
                .count()
        };
        Ok(most_used(used_of))
    }

    /// Every used address of `script`, receive before change, by index, and the scan's state.
    pub(super) async fn discover(
        self: &Arc<Self>,
        keys: &Keys,
        script: WalletScript,
        gap: u32,
        lookups: &mut Lookups,
    ) -> Result<(GapScan, Vec<Found>), ExplorerError> {
        let mut scan = GapScan::new(gap);
        let mut found = Vec::new();
        loop {
            let batch = scan.next_batch();
            if batch.is_empty() {
                break;
            }
            let places = batch.iter().map(|&(c, i)| (script, c, i)).collect();
            let targets = self.derive(keys, places).await?;
            let usage = self.usage_of(&targets, lookups).await?;
            for ((&(chain, index), target), usage) in batch.iter().zip(targets).zip(usage) {
                let Some(usage) = usage else { continue };
                scan.mark_used([(chain, index)]);
                found.push(Found {
                    chain,
                    index,
                    target,
                    usage,
                });
            }
        }
        if scan.is_too_large() {
            return Err(ExplorerError::TooLarge(format!(
                "a wallet view holds at most {MAX_USED_ADDRESSES} used addresses; this one has more"
            )));
        }
        found.sort_unstable_by_key(|f| (f.chain, f.index));
        Ok((scan, found))
    }

    /// Derivation takes about 0.1 ms per key on slow cores: off the async workers.
    async fn derive(&self, keys: &Keys, places: Vec<Place>) -> Result<Vec<Target>, ExplorerError> {
        let keys = keys.clone();
        let wanted = places.len();
        let targets = self
            .blocking(move || {
                let derived = places.into_iter();
                derived
                    .filter_map(|(s, c, i)| keys.target(s, c, i))
                    .collect::<Vec<_>>()
            })
            .await?;
        if targets.len() != wanted {
            return Err(ExplorerError::BadRequest(
                "the key has no such child".into(),
            ));
        }
        Ok(targets)
    }

    /// Whether each target is used (`None`: not): a stored history answers first, then the
    /// index, then the pool.
    async fn usage_of(
        &self,
        targets: &[Target],
        lookups: &mut Lookups,
    ) -> Result<Vec<Option<Usage>>, ExplorerError> {
        let mut asked = Vec::new();
        for target in targets {
            if lookups.seen.contains_key(&target.sh) {
                continue;
            }
            match self.cached_usage(&target.sh, lookups.tip) {
                Some(usage) => drop(lookups.seen.insert(target.sh, Some(usage))),
                None => asked.push(target.sh),
            }
        }
        self.look_up(asked, lookups).await?;
        let answer = targets.iter().map(|t| lookups.seen.get(&t.sh));
        Ok(answer.map(|u| u.cloned().flatten()).collect())
    }

    fn cached_usage(&self, sh: &ScriptHash, tip: BlockHash) -> Option<Usage> {
        let hit = self.addr.views.get(sh).filter(|c| c.tip == tip)?;
        let view = hit.view;
        let usable = view.scan.complete && !view.entries.is_empty();
        usable.then_some(Usage {
            pending: false,
            view: Some(view),
        })
    }

    async fn look_up(
        &self,
        asked: Vec<ScriptHash>,
        lookups: &mut Lookups,
    ) -> Result<(), ExplorerError> {
        if asked.is_empty() {
            return Ok(());
        }
        let shs = asked.clone();
        let (_, records) = self
            .read_unmoved(move |s| {
                let records = shs.iter().map(|sh| s.address_all(sh));
                records.collect::<abyss_store::Result<Vec<_>>>()
            })
            .await?;
        let mut unknown = Vec::new();
        for (sh, record) in asked.into_iter().zip(records) {
            match record {
                Some(record) if !record.entries.is_empty() => {
                    let usage = self.stored_usage(sh, Some(record), lookups);
                    lookups.seen.insert(sh, Some(usage));
                }
                record => unknown.push((sh, record)),
            }
        }
        self.look_up_new(unknown, lookups).await
    }

    /// Addresses without a stored history: ask the index, and the pool about the rest.
    async fn look_up_new(
        &self,
        unknown: Vec<(ScriptHash, Option<AddressRecord>)>,
        lookups: &mut Lookups,
    ) -> Result<(), ExplorerError> {
        if unknown.is_empty() {
            return Ok(());
        }
        self.up
            .index
            .wait_ready(self.cfg.electrs_wait())
            .await
            .map_err(|e| ExplorerError::TooBusy(format!("electrs index: {e}")))?;
        let shs: Vec<ScriptHash> = unknown.iter().map(|(sh, _)| *sh).collect();
        let funded = self.up.index.has_funding_many(&shs).await?;
        for ((sh, record), funded) in unknown.into_iter().zip(funded) {
            let usage = if funded {
                Some(self.stored_usage(sh, record, lookups))
            } else {
                let paid = !self
                    .mempool
                    .touching(&sh, std::iter::empty())
                    .txids
                    .is_empty();
                paid.then_some(Usage {
                    pending: true,
                    view: None,
                })
            };
            lookups.seen.insert(sh, usage);
        }
        Ok(())
    }

    /// A used address: its stored record serves as it is when it reaches the height asked for.
    fn stored_usage(
        &self,
        sh: ScriptHash,
        record: Option<AddressRecord>,
        lookups: &Lookups,
    ) -> Usage {
        let settled = record
            .filter(|r| r.scan.complete && r.scan.as_of_height >= lookups.height)
            .map(|record| {
                let current = record.scan.as_of_height >= self.headers.tip().height;
                let view = AddrView::from_record(record);
                if current {
                    self.keep_view(sh, lookups.tip, view)
                } else {
                    Arc::new(view)
                }
            });
        Usage {
            pending: false,
            view: settled,
        }
    }
}

/// The first type by preference among those with the most used addresses, and the other used
/// ones.
fn most_used(used_of: impl Fn(WalletScript) -> usize) -> (WalletScript, Vec<WalletScript>) {
    let mut best = WalletScript::BY_PREFERENCE[0];
    for script in WalletScript::BY_PREFERENCE {
        if used_of(script) > used_of(best) {
            best = script;
        }
    }
    let others = WalletScript::BY_PREFERENCE
        .into_iter()
        .filter(|s| *s != best && used_of(*s) > 0)
        .collect();
    (best, others)
}
