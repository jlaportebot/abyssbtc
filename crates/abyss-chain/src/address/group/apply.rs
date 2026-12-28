//! Looking through the blocks of one step for every member at once, and applying what is found.

use super::Group;
use crate::address::scan::BlockBatch;
use abyss_core::scan::{scan_inputs, scan_outputs_of, FundingHit, ScriptSet, SpendingHit};
use abyss_core::{parse_block, ExplorerError, OutPoint};
use rustc_hash::{FxHashMap, FxHashSet};

/// What one block holds for the group.
pub(super) struct Found {
    height: u32,
    funding: Vec<(usize, FundingHit)>,
    spending: Vec<SpendingHit>,
}

/// Ascending: the outputs of every script of a block first, then the inputs spending anything
/// wanted so far.
pub(super) fn scan_group(
    blocks: &BlockBatch,
    scripts: &ScriptSet,
    mut wanted: FxHashSet<OutPoint>,
) -> Result<Vec<Found>, ExplorerError> {
    let mut found = Vec::with_capacity(blocks.len());
    for (height, raw) in blocks {
        let block = parse_block(raw)
            .map_err(|e| ExplorerError::Upstream(format!("block {height}: {e}")))?;
        let funding = scan_outputs_of(&block, scripts);
        wanted.extend(funding.iter().map(|(_, hit)| outpoint_of(hit)));
        let spending = scan_inputs(&block, &wanted);
        found.push(Found {
            height: *height,
            funding,
            spending,
        });
    }
    Ok(found)
}

fn outpoint_of(hit: &FundingHit) -> OutPoint {
    OutPoint {
        txid: hit.txid,
        vout: hit.vout,
    }
}

/// What a step added to the members' histories, for the plan.
#[derive(Default)]
pub(super) struct Applied {
    /// New outputs: member, output, height.
    pub funded: Vec<(usize, OutPoint, u32)>,
    pub spent: Vec<OutPoint>,
    /// Members whose history changed.
    pub touched: FxHashSet<usize>,
}

impl Group {
    /// Apply the finds of `blocks` (ascending) to the members that are not settled yet.
    pub(super) fn apply(&mut self, found: &[Found]) -> Applied {
        let mut applied = Applied::default();
        let mut new_owners = FxHashMap::default();
        for block in found {
            self.apply_funding(block, &mut applied, &mut new_owners);
            self.apply_spending(block, &mut applied, &new_owners);
        }
        applied
    }

    fn apply_funding(
        &mut self,
        block: &Found,
        applied: &mut Applied,
        new_owners: &mut FxHashMap<OutPoint, usize>,
    ) {
        for (member, hit) in &block.funding {
            if self.plan.is_settled(*member) {
                continue;
            }
            let slot = &mut self.slots[*member];
            if !slot
                .job
                .shared
                .lock()
                .state
                .apply_funding(block.height, hit)
            {
                continue;
            }
            slot.grew_at(block.height);
            let outpoint = outpoint_of(hit);
            new_owners.insert(outpoint, *member);
            applied.funded.push((*member, outpoint, block.height));
            applied.touched.insert(*member);
        }
    }

    fn apply_spending(
        &mut self,
        block: &Found,
        applied: &mut Applied,
        new_owners: &FxHashMap<OutPoint, usize>,
    ) {
        for hit in &block.spending {
            let owner = new_owners.get(&hit.prevout).copied();
            let Some(member) = owner.or_else(|| self.plan.owner(&hit.prevout)) else {
                continue;
            };
            let job = &self.slots[member].job;
            if job.shared.lock().state.apply_spend(block.height, hit) {
                applied.spent.push(hit.prevout);
                applied.touched.insert(member);
            }
        }
    }
}
