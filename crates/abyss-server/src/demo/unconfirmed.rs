//! The demo's unconfirmed transactions: every one has a place in the projection, one pair is a
//! child paying for its parent, and one payment has been bumped once.

use super::{demo_txid, BASE_TIME};
use abyss_core::unconfirmed::{
    MempoolPlace, PackageTx, Relation, Relatives, ReplacementEvent, ReplacementList,
    TxReplacements, TxVersion, VersionState,
};
use abyss_core::Txid;

/// The txid class of the demo's mempool.
const POOL: u8 = 0xc0;

/// The parent of the demo's child-pays-for-parent pair.
#[must_use]
pub fn demo_cpfp_parent() -> Txid {
    demo_txid(POOL, 1)
}

/// The child of the demo's child-pays-for-parent pair.
#[must_use]
pub fn demo_cpfp_child() -> Txid {
    demo_txid(POOL, 2)
}

/// The demo's replaced transaction, which the mempool no longer holds.
#[must_use]
pub fn demo_replaced() -> Txid {
    demo_txid(0xef, 1)
}

/// What replaced [`demo_replaced`].
#[must_use]
pub fn demo_replacement() -> Txid {
    demo_txid(POOL, 3)
}

const VSIZE: u32 = 141;
const PARENT_FEE: u64 = 141;
const CHILD_FEE: u64 = 4_479;
/// (4479 + 141) / 282 sat/vB.
const PACKAGE_RATE: f64 = 16.38;
const REPLACED_FEE: u64 = 1_410;
const REPLACEMENT_FEE: u64 = 2_310;
const VALUE_OUT: u64 = 100_000;
const VSIZE_AHEAD: u64 = 123_456;

fn relative(txid: Txid, relation: Relation, fee: u64) -> (Relatives, PackageTx) {
    let sums = Relatives {
        count: 1,
        vsize: u64::from(VSIZE),
        fees: fee,
    };
    let row = PackageTx {
        txid,
        relation,
        fee,
        vsize: VSIZE,
        fee_rate: fee as f64 / f64::from(VSIZE),
    };
    (sums, row)
}

/// The `mempool` part of a demo transaction.
pub(super) fn place(txid: Txid) -> MempoolPlace {
    let mut place = MempoolPlace {
        effective_fee_rate: PACKAGE_RATE,
        block: Some(0),
        vsize_ahead: Some(VSIZE_AHEAD),
        ancestors: Relatives::default(),
        descendants: Relatives::default(),
        package: Vec::new(),
        package_total: 0,
    };
    if txid == demo_cpfp_parent() {
        let (sums, row) = relative(demo_cpfp_child(), Relation::Descendant, CHILD_FEE);
        (place.descendants, place.package, place.package_total) = (sums, vec![row], 1);
    } else if txid == demo_cpfp_child() {
        let (sums, row) = relative(demo_cpfp_parent(), Relation::Ancestor, PARENT_FEE);
        (place.ancestors, place.package, place.package_total) = (sums, vec![row], 1);
    }
    place
}

fn version(txid: Txid, fee: u64, state: VersionState, now: u32) -> TxVersion {
    let replaced = state == VersionState::Replaced;
    TxVersion {
        txid,
        fee: Some(fee),
        vsize: VSIZE,
        fee_rate: Some(abyss_core::fee::fee_rate(fee, u64::from(VSIZE))),
        value_out: VALUE_OUT,
        first_seen: if replaced { now - 60 } else { now },
        replaced_at: replaced.then_some(now),
        replaced_by: replaced.then(demo_replacement),
        evicted_with: None,
        signalled: true,
        state,
    }
}

fn event(now: u32) -> ReplacementEvent {
    ReplacementEvent {
        at: now,
        old: version(demo_replaced(), REPLACED_FEE, VersionState::Replaced, now),
        new: version(demo_replacement(), REPLACEMENT_FEE, VersionState::Pool, now),
    }
}

/// The history of `txid`.
pub(super) fn replacements_of(txid: Txid) -> TxReplacements {
    if txid != demo_replaced() && txid != demo_replacement() {
        return TxReplacements {
            replaced_by: None,
            current: txid,
            versions: Vec::new(),
        };
    }
    let event = event(BASE_TIME);
    TxReplacements {
        replaced_by: (txid == demo_replaced()).then(demo_replacement),
        current: demo_replacement(),
        versions: vec![event.new, event.old],
    }
}

/// The demo's one replacement.
pub(super) fn replacement_list() -> ReplacementList {
    ReplacementList {
        replacements: vec![event(BASE_TIME)],
        since: BASE_TIME - 3_600,
    }
}
