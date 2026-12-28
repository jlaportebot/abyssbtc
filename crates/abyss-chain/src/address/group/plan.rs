//! Which blocks one scan for many addresses reads, in which order, and when each address is
//! done. Pure: the runner reads the blocks and asks the index; this only keeps the books.
//!
//! Every block is visited once. Funding heights (and the gap of a recently complete record)
//! and the heights the index later names for spends wait in one queue, lowest first. So when a
//! block is visited, every funding height below it has been: each output funded at or below it
//! is already known, and a spend in any visited block is found without asking the index. A
//! candidate the index names at a visited height is therefore a prefix collision.

use abyss_core::OutPoint;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

/// Heights of one [`Step::Visit`].
pub(crate) const VISIT_HEIGHTS: usize = 8;
/// Visited blocks between two probes of the members that have no funding height left.
pub(crate) const PROBE_EVERY: usize = 64;

/// What one address brings to the scan.
#[derive(Debug, Default, Clone)]
pub(crate) struct Member {
    /// `as_of` of its complete stored record; `None` for a first scan.
    pub since: Option<u32>,
    /// Funding heights the index has in `(since, tip]`. Ignored when `near`.
    pub funding: Vec<u32>,
    /// The record is so recent that every block since is read and the index is not needed.
    pub near: bool,
    /// The record's unspent outputs with their funding heights.
    pub unspent: Vec<(OutPoint, u32)>,
}

/// What the runner does next.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// Read these blocks (ascending) and report with [`Plan::visited`].
    Visit(Vec<u32>),
    /// Ask the index where these outputs were spent and report with [`Plan::probed`].
    Probe(Vec<OutPoint>),
    /// These members' histories are whole.
    Settled(Vec<usize>),
    /// Every member is settled.
    Done,
}

/// An output whose spend is not known yet.
#[derive(Debug, Clone, Copy)]
struct Open {
    member: usize,
    /// The lowest height a spend of it can be at.
    min_spend: u32,
    probed: bool,
}

/// Heights and outputs one member still waits for.
#[derive(Debug, Default, Clone, Copy)]
struct Progress {
    near: bool,
    funding_left: usize,
    candidates_left: usize,
    unprobed: usize,
    settled: bool,
}

impl Progress {
    fn is_complete(&self) -> bool {
        self.funding_left == 0 && self.candidates_left == 0 && (self.near || self.unprobed == 0)
    }
}

/// Who waits for one height.
#[derive(Debug, Default)]
struct Waiters {
    funding: Vec<usize>,
    candidates: Vec<usize>,
}

/// The bookkeeping of one scan.
#[derive(Debug)]
pub(crate) struct Plan {
    tip: u32,
    members: Vec<Progress>,
    /// Heights not handed out yet.
    queue: BTreeMap<u32, Waiters>,
    in_flight: Vec<(u32, Waiters)>,
    visited: FxHashSet<u32>,
    open: FxHashMap<OutPoint, Open>,
    /// Queued or in-flight heights that some member funds in.
    funding_heights_left: usize,
    visits_since_probe: usize,
    /// Members that became complete and were not reported yet.
    newly_settled: Vec<usize>,
}

impl Plan {
    pub(crate) fn new(tip: u32, members: &[Member]) -> Self {
        let mut plan = Self {
            tip,
            members: Vec::with_capacity(members.len()),
            queue: BTreeMap::new(),
            in_flight: Vec::new(),
            visited: FxHashSet::default(),
            open: FxHashMap::default(),
            funding_heights_left: 0,
            visits_since_probe: 0,
            newly_settled: Vec::new(),
        };
        for (index, member) in members.iter().enumerate() {
            plan.add(index, member);
        }
        plan.funding_heights_left = plan.queue.len();
        (0..members.len()).for_each(|m| plan.settle_if_complete(m));
        plan
    }

    fn add(&mut self, index: usize, member: &Member) {
        let after = member.since.map_or(0, |since| since.saturating_add(1));
        let heights: Vec<u32> = if member.near {
            (after..=self.tip).collect()
        } else {
            let mut listed = member.funding.clone();
            listed.sort_unstable();
            listed.dedup();
            listed.retain(|h| *h >= after && *h <= self.tip);
            listed
        };
        for height in &heights {
            self.queue.entry(*height).or_default().funding.push(index);
        }
        self.members.push(Progress {
            near: member.near,
            funding_left: heights.len(),
            ..Progress::default()
        });
        for (outpoint, funded_at) in &member.unspent {
            self.open_output(index, *outpoint, after.max(*funded_at));
        }
    }

    fn open_output(&mut self, member: usize, outpoint: OutPoint, min_spend: u32) {
        let open = Open {
            member,
            min_spend,
            probed: false,
        };
        if self.open.insert(outpoint, open).is_none() {
            self.members[member].unprobed += 1;
        }
    }

    /// Outputs a visited block may spend.
    pub(crate) fn open_outpoints(&self) -> impl Iterator<Item = &OutPoint> {
        self.open.keys()
    }

    /// The member an open output belongs to.
    pub(crate) fn owner(&self, outpoint: &OutPoint) -> Option<usize> {
        self.open.get(outpoint).map(|o| o.member)
    }

    /// Heights waiting to be visited.
    pub(crate) fn queued_heights(&self) -> usize {
        self.queue.len()
    }

    /// True once `member` has been reported in a [`Step::Settled`], or is about to be.
    pub(crate) fn is_settled(&self, member: usize) -> bool {
        self.members[member].settled
    }

    pub(crate) fn next(&mut self) -> Step {
        if !self.newly_settled.is_empty() {
            return Step::Settled(std::mem::take(&mut self.newly_settled));
        }
        let due = self.due_probes();
        if !due.is_empty() {
            return Step::Probe(due);
        }
        if self.queue.is_empty() {
            return Step::Done;
        }
        Step::Visit(self.hand_out())
    }

    /// Outputs to ask the index about now: all of them once the funding heights are used up,
    /// and every [`PROBE_EVERY`] blocks those of members with none left.
    fn due_probes(&mut self) -> Vec<OutPoint> {
        let used_up = self.funding_heights_left == 0;
        if !used_up && self.visits_since_probe < PROBE_EVERY {
            return Vec::new();
        }
        self.visits_since_probe = 0;
        let members = &self.members;
        self.open
            .iter()
            .filter(|(_, o)| {
                let member = &members[o.member];
                !o.probed && !member.near && member.funding_left == 0
            })
            .map(|(outpoint, _)| *outpoint)
            .collect()
    }

    fn hand_out(&mut self) -> Vec<u32> {
        while self.in_flight.len() < VISIT_HEIGHTS {
            let Some(next) = self.queue.pop_first() else {
                break;
            };
            self.in_flight.push(next);
        }
        self.in_flight.iter().map(|(height, _)| *height).collect()
    }

    /// The blocks of the last [`Step::Visit`] were read: `funded` are the outputs they added
    /// (member, output, height), `spent` the open outputs they spent.
    pub(crate) fn visited(&mut self, funded: &[(usize, OutPoint, u32)], spent: &[OutPoint]) {
        for (member, outpoint, height) in funded {
            if !self.members[*member].settled {
                self.open_output(*member, *outpoint, *height);
            }
        }
        for outpoint in spent {
            self.close(outpoint);
        }
        for (height, waiters) in std::mem::take(&mut self.in_flight) {
            self.arrive(height, waiters);
        }
    }

    fn arrive(&mut self, height: u32, waiters: Waiters) {
        self.visited.insert(height);
        self.visits_since_probe += 1;
        if !waiters.funding.is_empty() {
            self.funding_heights_left -= 1;
        }
        for member in waiters.funding {
            self.members[member].funding_left -= 1;
            self.settle_if_complete(member);
        }
        for member in waiters.candidates {
            self.members[member].candidates_left -= 1;
            self.settle_if_complete(member);
        }
    }

    fn close(&mut self, outpoint: &OutPoint) {
        let Some(open) = self.open.remove(outpoint) else {
            return;
        };
        if !open.probed {
            self.members[open.member].unprobed -= 1;
        }
        self.settle_if_complete(open.member);
    }

    /// The index's candidate spend heights of the outputs of the last [`Step::Probe`].
    pub(crate) fn probed(&mut self, candidates: &[(OutPoint, Vec<u32>)]) {
        for (outpoint, heights) in candidates {
            let Some(open) = self.open.get_mut(outpoint) else {
                continue;
            };
            if open.probed {
                continue;
            }
            open.probed = true;
            let (member, min_spend) = (open.member, open.min_spend);
            self.members[member].unprobed -= 1;
            for height in heights {
                self.queue_candidate(member, min_spend, *height);
            }
            self.settle_if_complete(member);
        }
    }

    fn queue_candidate(&mut self, member: usize, min_spend: u32, height: u32) {
        if height < min_spend || height > self.tip || self.visited.contains(&height) {
            return;
        }
        let waiters = self.queue.entry(height).or_default();
        if !waiters.candidates.contains(&member) {
            waiters.candidates.push(member);
            self.members[member].candidates_left += 1;
        }
    }

    fn settle_if_complete(&mut self, member: usize) {
        let progress = &mut self.members[member];
        if progress.settled || !progress.is_complete() {
            return;
        }
        progress.settled = true;
        self.newly_settled.push(member);
    }
}
