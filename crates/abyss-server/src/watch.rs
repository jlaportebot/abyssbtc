//! What one `/api/events` client watches, and what a chain event tells it.
//!
//! A watched address is paid when an output script matches, and pays when an input spends one of
//! its outputs. The spent script is not in the transaction, and asking the node for it would cost
//! a call per transaction, so the watch keeps the address' unspent outpoints instead: loaded when a
//! client starts watching, extended by the pool transactions that pay it, and reloaded after a
//! block that funds it. A client that watches no address loads nothing.
//!
//! Clients watching one address share its set, which goes with the last of them. It only grows:
//! an output spent once never comes up again, unless a reorg unspends it, and a removal by one
//! client's stream would hide the spend from the others. Above [`MAX_WATCHED_OUTPOINTS`] an
//! address is not tracked: its spends are not reported.

use crate::sse::json_event;
use abyss_core::explorer::{AddressWatch, BlockDigest};
use abyss_core::{ChainEvent, OutPoint, ScriptHash, Txid};
use axum::response::sse::Event;
use parking_lot::Mutex;
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Weak};

/// Outpoints kept for one watched address, about 5 MB of memory when full.
pub(crate) const MAX_WATCHED_OUTPOINTS: usize = 100_000;

/// The outpoints of one address; `None` once it has had more than [`MAX_WATCHED_OUTPOINTS`].
struct Held(Mutex<Option<HashSet<OutPoint>>>);

impl Default for Held {
    fn default() -> Self {
        Self(Mutex::new(Some(HashSet::new())))
    }
}

impl Held {
    fn add(&self, outpoints: impl IntoIterator<Item = OutPoint>) {
        let mut held = self.0.lock();
        let Some(set) = held.as_mut() else { return };
        for outpoint in outpoints {
            set.insert(outpoint);
            if set.len() > MAX_WATCHED_OUTPOINTS {
                *held = None;
                return;
            }
        }
    }

    fn holds(&self, outpoint: &OutPoint) -> bool {
        self.0
            .lock()
            .as_ref()
            .is_some_and(|set| set.contains(outpoint))
    }

    fn holds_any<'a>(&self, outpoints: impl IntoIterator<Item = &'a OutPoint>) -> bool {
        let held = self.0.lock();
        held.as_ref()
            .is_some_and(|set| outpoints.into_iter().any(|op| set.contains(op)))
    }
}

/// The sets of the watched addresses, by script.
#[derive(Default)]
pub(crate) struct WatchSets(Mutex<HashMap<ScriptHash, Weak<Held>>>);

impl WatchSets {
    fn set_of(&self, script: ScriptHash) -> Arc<Held> {
        let mut sets = self.0.lock();
        if let Some(held) = sets.get(&script).and_then(Weak::upgrade) {
            return held;
        }
        sets.retain(|_, held| held.strong_count() > 0);
        let held = Arc::new(Held::default());
        sets.insert(script, Arc::downgrade(&held));
        held
    }
}

#[derive(Default)]
pub(crate) struct Watch {
    pub txids: HashSet<Txid>,
    pub scripts: HashMap<ScriptHash, String>,
    /// The outpoints of each watched script.
    held: HashMap<ScriptHash, Arc<Held>>,
    /// Pool transactions this client was told of, with the addresses named.
    pooled: HashMap<Txid, HashSet<ScriptHash>>,
    /// Watched scripts whose outputs have not been loaded yet (a load can fail).
    unloaded: HashSet<ScriptHash>,
}

#[derive(Serialize)]
struct TxConfirmed {
    txid: Txid,
    height: u32,
}

#[derive(Serialize)]
struct TxReplaced {
    txid: Txid,
    by: Txid,
}

#[derive(Serialize)]
struct AddressActivity<'a> {
    address: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    txid: Option<Txid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    height: Option<u32>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    removed: bool,
}

#[derive(Serialize)]
struct Resync {
    reason: &'static str,
    detail: u64,
}

impl Watch {
    /// Watch `address`; its outputs are still to be loaded.
    pub fn watch_address(&mut self, script: ScriptHash, address: String) {
        self.scripts.insert(script, address);
        self.held.insert(script, Arc::default());
        self.unloaded.insert(script);
    }

    /// Use the sets other clients watching the same addresses use.
    pub fn share(&mut self, sets: &WatchSets) {
        for (script, held) in &mut self.held {
            *held = sets.set_of(*script);
        }
    }

    /// The scripts still to be loaded.
    pub fn unloaded(&self) -> Vec<ScriptHash> {
        self.unloaded.iter().copied().collect()
    }

    /// Take in what is known of a watched address.
    pub fn learn(&mut self, script: ScriptHash, known: AddressWatch) {
        self.unloaded.remove(&script);
        if let Some(held) = self.held.get(&script) {
            held.add(known.outpoints);
        }
        for txid in known.pool_txids {
            self.pooled.entry(txid).or_default().insert(script);
        }
    }

    /// The SSE events of `event`, and the watched scripts whose outpoints must be reloaded.
    pub fn expand(&mut self, event: &ChainEvent, out: &mut VecDeque<Event>) -> Vec<ScriptHash> {
        match event {
            ChainEvent::Block { summary, digest } => {
                out.extend(json_event("block", &**summary));
                return self.block(summary.height, digest, out);
            }
            ChainEvent::Mempool(stats) => out.extend(json_event("mempool", stats)),
            ChainEvent::MempoolTx {
                txid,
                outputs,
                spends,
            } => self.pool_tx(*txid, outputs, spends, out),
            ChainEvent::MempoolGone { txids } => self.gone(txids, out),
            ChainEvent::TxReplaced { txid, by } => self.replaced(*txid, *by, out),
            ChainEvent::Reorg { fork_height } => {
                out.extend(resync("reorg", u64::from(*fork_height)));
                return self.scripts.keys().copied().collect();
            }
        }
        Vec::new()
    }

    fn block(
        &mut self,
        height: u32,
        digest: &BlockDigest,
        out: &mut VecDeque<Event>,
    ) -> Vec<ScriptHash> {
        for txid in self.txids.iter().filter(|t| digest.txids.contains(*t)) {
            out.extend(json_event(
                "tx_confirmed",
                &TxConfirmed {
                    txid: *txid,
                    height,
                },
            ));
        }
        let funded: Vec<ScriptHash> = self
            .scripts
            .keys()
            .filter(|h| digest.scripts.contains(*h))
            .copied()
            .collect();
        let mut touched: HashSet<ScriptHash> = funded.iter().copied().collect();
        let paying = self
            .held
            .iter()
            .filter(|(_, held)| held.holds_any(&digest.spent));
        touched.extend(paying.map(|(script, _)| *script));
        self.pooled.retain(|txid, _| !digest.txids.contains(txid));
        for script in &touched {
            out.extend(self.activity(script, None, Some(height), false));
        }
        let mut reload: HashSet<ScriptHash> = funded.into_iter().collect();
        reload.extend(&self.unloaded);
        reload.into_iter().collect()
    }

    fn pool_tx(
        &mut self,
        txid: Txid,
        outputs: &[ScriptHash],
        spends: &[OutPoint],
        out: &mut VecDeque<Event>,
    ) {
        if self.scripts.is_empty() {
            return;
        }
        let mut touched: HashSet<ScriptHash> = self
            .held
            .iter()
            .filter(|(_, held)| spends.iter().any(|op| held.holds(op)))
            .map(|(script, _)| *script)
            .collect();
        for (vout, script) in (0..).zip(outputs) {
            if let Some(held) = self.held.get(script) {
                held.add([OutPoint { txid, vout }]);
                touched.insert(*script);
            }
        }
        for script in &touched {
            out.extend(self.activity(script, Some(txid), None, false));
        }
        if !touched.is_empty() {
            self.pooled.insert(txid, touched);
        }
    }

    /// The txid stays watched: should a block mine it after all, that is still reported.
    fn replaced(&self, txid: Txid, by: Txid, out: &mut VecDeque<Event>) {
        if self.txids.contains(&txid) {
            out.extend(json_event("tx_replaced", &TxReplaced { txid, by }));
        }
    }

    fn gone(&mut self, txids: &[Txid], out: &mut VecDeque<Event>) {
        for txid in txids {
            for script in self.pooled.remove(txid).iter().flatten() {
                out.extend(self.activity(script, Some(*txid), None, true));
            }
        }
    }

    fn activity(
        &self,
        script: &ScriptHash,
        txid: Option<Txid>,
        height: Option<u32>,
        removed: bool,
    ) -> Option<Event> {
        let address = self.scripts.get(script)?;
        let payload = AddressActivity {
            address,
            txid,
            height,
            removed,
        };
        json_event("address", &payload)
    }
}

/// A `resync` event: the client must reload what it shows.
pub(crate) fn resync(reason: &'static str, detail: u64) -> Option<Event> {
    json_event("resync", &Resync { reason, detail })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr as _;
    use std::sync::Arc;

    const ADDRESS: &str = "watched";

    fn txid(n: u8) -> Txid {
        Txid::from_str(&format!("{n:02x}").repeat(32)).expect("txid")
    }

    fn mine() -> ScriptHash {
        ScriptHash::of(b"mine")
    }

    fn held() -> OutPoint {
        OutPoint {
            txid: txid(1),
            vout: 0,
        }
    }

    /// Watches one address that holds one output.
    fn watching() -> Watch {
        let mut watch = Watch::default();
        watch.watch_address(mine(), ADDRESS.to_owned());
        let known = AddressWatch {
            outpoints: vec![held()],
            pool_txids: Vec::new(),
        };
        watch.learn(mine(), known);
        watch
    }

    fn told(watch: &mut Watch, event: &ChainEvent) -> String {
        let mut out = VecDeque::new();
        watch.expand(event, &mut out);
        format!("{out:?}")
    }

    /// Spends the watched output and pays somebody else only.
    fn sweep() -> ChainEvent {
        ChainEvent::MempoolTx {
            txid: txid(2),
            outputs: Arc::new(vec![ScriptHash::of(b"other")]),
            spends: Arc::new(vec![held()]),
        }
    }

    #[test]
    fn a_pool_spend_without_change_is_reported() {
        let told = told(&mut watching(), &sweep());
        assert!(told.contains(ADDRESS), "{told}");
        assert!(told.contains(&txid(2).to_string()), "{told}");
    }

    #[test]
    fn a_reported_transaction_leaving_the_pool_is_reported() {
        let mut watch = watching();
        told(&mut watch, &sweep());
        let gone = ChainEvent::MempoolGone {
            txids: Arc::new(vec![txid(2), txid(3)]),
        };
        let first = told(&mut watch, &gone);
        assert!(first.contains(ADDRESS), "{first}");
        assert!(first.contains("removed"), "{first}");
        assert!(!told(&mut watch, &gone).contains(ADDRESS), "once");
    }

    #[test]
    fn a_watched_transaction_that_is_replaced_is_told_so_and_never_confirmed_by_its_successor() {
        let mut watch = Watch::default();
        watch.txids.insert(txid(2));
        let replaced = |old| ChainEvent::TxReplaced {
            txid: txid(old),
            by: txid(3),
        };
        let told_now = told(&mut watch, &replaced(2));
        assert!(told_now.contains("tx_replaced"), "{told_now}");
        assert!(told_now.contains(&txid(3).to_string()), "{told_now}");
        assert!(!told(&mut watch, &replaced(4)).contains("tx_replaced"));
        let digest = BlockDigest {
            txids: [txid(3)].into(),
            ..BlockDigest::default()
        };
        let mut out = VecDeque::new();
        watch.block(7, &digest, &mut out);
        assert!(!format!("{out:?}").contains("tx_confirmed"), "{out:?}");
    }

    #[test]
    fn a_mined_spend_without_change_is_reported() {
        let mut watch = watching();
        let digest = BlockDigest {
            spent: [held()].into(),
            ..BlockDigest::default()
        };
        let mut out = VecDeque::new();
        watch.block(7, &digest, &mut out);
        let told = format!("{out:?}");
        assert!(told.contains(ADDRESS), "{told}");
    }

    /// The first `n` outputs of one transaction.
    fn outputs_of(n: usize) -> Vec<OutPoint> {
        let numbered = |vout| OutPoint {
            txid: txid(9),
            vout,
        };
        (0..).map(numbered).take(n).collect()
    }

    fn watching_outputs(n: usize) -> Watch {
        let mut watch = watching();
        let known = AddressWatch {
            outpoints: outputs_of(n - 1),
            pool_txids: Vec::new(),
        };
        watch.learn(mine(), known);
        watch
    }

    #[test]
    fn spends_are_reported_up_to_the_limit() {
        let mut watch = watching_outputs(MAX_WATCHED_OUTPOINTS);
        assert!(told(&mut watch, &sweep()).contains(ADDRESS));
    }

    #[test]
    fn above_the_limit_only_incoming_payments_and_blocks_are_reported() {
        let mut watch = watching_outputs(MAX_WATCHED_OUTPOINTS + 1);
        assert!(!told(&mut watch, &sweep()).contains(ADDRESS));
        let pay = ChainEvent::MempoolTx {
            txid: txid(5),
            outputs: Arc::new(vec![mine()]),
            spends: Arc::new(Vec::new()),
        };
        assert!(told(&mut watch, &pay).contains(ADDRESS), "incoming");
        let digest = BlockDigest {
            scripts: [mine()].into(),
            ..BlockDigest::default()
        };
        let mut out = VecDeque::new();
        watch.block(7, &digest, &mut out);
        assert!(format!("{out:?}").contains(ADDRESS), "funding block");
    }

    #[test]
    fn watchers_of_one_address_share_its_set_until_the_last_leaves() {
        let sets = WatchSets::default();
        let mut first = watching();
        let mut second = watching();
        first.share(&sets);
        second.share(&sets);
        assert!(Arc::ptr_eq(&first.held[&mine()], &second.held[&mine()]));
        first.learn(
            mine(),
            AddressWatch {
                outpoints: vec![held()],
                pool_txids: Vec::new(),
            },
        );
        assert!(told(&mut first, &sweep()).contains(ADDRESS));
        assert!(
            told(&mut second, &sweep()).contains(ADDRESS),
            "both hear it"
        );
        let kept = Arc::downgrade(&first.held[&mine()]);
        drop((first, second));
        assert!(kept.upgrade().is_none());
    }

    #[test]
    fn a_new_payment_is_followed_when_it_is_spent() {
        let mut watch = watching();
        let pay = ChainEvent::MempoolTx {
            txid: txid(5),
            outputs: Arc::new(vec![ScriptHash::of(b"other"), mine()]),
            spends: Arc::new(Vec::new()),
        };
        assert!(told(&mut watch, &pay).contains(ADDRESS));
        let spend = ChainEvent::MempoolTx {
            txid: txid(6),
            outputs: Arc::new(Vec::new()),
            spends: Arc::new(vec![OutPoint {
                txid: txid(5),
                vout: 1,
            }]),
        };
        assert!(told(&mut watch, &spend).contains(ADDRESS));
    }
}
