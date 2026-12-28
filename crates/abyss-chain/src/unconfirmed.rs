//! The `mempool` part of an unconfirmed transaction: its place in the projection and the
//! transactions it is tied to.

use crate::mempool::{Member, Package};
use crate::mempool_feed::MempoolHub;
use abyss_core::fee::{fee_rate, round_rate};
use abyss_core::unconfirmed::{MempoolPlace, PackageTx, Relation, Relatives, MAX_PACKAGE_ROWS};
use abyss_core::Txid;

/// The place of `txid`; `None` when the pool does not hold it. A transaction newer than the
/// latest snapshot, or not picked by it, is rated by its ancestor package and has no block.
pub(crate) fn place_of(pool: &MempoolHub, txid: &Txid) -> Option<MempoolPlace> {
    let package = pool.package(txid)?;
    let position = pool.snapshot().position(txid);
    let own = package.own;
    let effective_fee_rate = match position {
        // The snapshot holds rates in single precision: a lone transaction keeps its exact one.
        Some(p) if p.rate == exact_rate(own.fee, u64::from(own.vsize)) as f32 => {
            fee_rate(own.fee, u64::from(own.vsize))
        }
        Some(p) => round_rate(f64::from(p.rate)),
        None => unprojected_rate(&package),
    };
    let ancestors = sums(&package.ancestors);
    let descendants = sums(&package.descendants);
    Some(MempoolPlace {
        effective_fee_rate,
        block: position.map(|p| p.block),
        vsize_ahead: position.map(|p| p.vsize_ahead),
        ancestors,
        descendants,
        package: rows(&package),
        package_total: ancestors.count + descendants.count,
    })
}

fn exact_rate(fee: u64, vsize: u64) -> f64 {
    fee as f64 / vsize.max(1) as f64
}

/// The rate of the transaction with its ancestors, but never above its own: ancestors that pay
/// more are mined first and leave it to stand alone.
fn unprojected_rate(package: &Package) -> f64 {
    let own = package.own;
    let above = sums(&package.ancestors);
    let together = exact_rate(own.fee + above.fees, u64::from(own.vsize) + above.vsize);
    round_rate(together.min(exact_rate(own.fee, u64::from(own.vsize))))
}

fn sums(members: &[Member]) -> Relatives {
    Relatives {
        count: u32::try_from(members.len()).unwrap_or(u32::MAX),
        vsize: members.iter().map(|m| u64::from(m.vsize)).sum(),
        fees: members.iter().map(|m| m.fee).sum(),
    }
}

/// Ancestors first, then descendants, cut at [`MAX_PACKAGE_ROWS`].
fn rows(package: &Package) -> Vec<PackageTx> {
    let above = package.ancestors.iter().map(|m| (m, Relation::Ancestor));
    let below = package
        .descendants
        .iter()
        .map(|m| (m, Relation::Descendant));
    above
        .chain(below)
        .take(MAX_PACKAGE_ROWS)
        .map(|(member, relation)| PackageTx {
            txid: member.txid,
            relation,
            fee: member.fee,
            vsize: member.vsize,
            fee_rate: fee_rate(member.fee, u64::from(member.vsize)),
        })
        .collect()
}

#[cfg(test)]
#[path = "unconfirmed_tests.rs"]
mod tests;
