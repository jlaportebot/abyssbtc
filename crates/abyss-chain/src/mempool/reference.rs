//! Slow, obviously-correct package selection used to cross-check `projection`.

use super::projection::{select_blocks, PoolGraph};
use super::MempoolConfig;
use std::collections::{BTreeMap, BTreeSet};

/// A pool as plain vectors (parents have smaller ids than their children).
#[derive(Debug, Clone)]
pub(super) struct TestPool {
    pub fee: Vec<u64>,
    pub vsize: Vec<u32>,
    pub weight: Vec<u32>,
    pub parents: Vec<Vec<u32>>,
}

impl TestPool {
    pub fn graph(&self) -> PoolGraph {
        let mut g = PoolGraph::with_capacity(self.fee.len());
        let mut has_child = vec![false; self.fee.len()];
        for parents in &self.parents {
            for &p in parents {
                has_child[p as usize] = true;
            }
        }
        for (i, &child) in has_child.iter().enumerate() {
            let (fee, vsize, weight) = (self.fee[i], self.vsize[i], self.weight[i]);
            if self.parents[i].is_empty() && !child {
                g.push_isolated(fee, vsize, weight);
            } else {
                g.push_linked(fee, vsize, weight, self.parents[i].iter().copied());
            }
        }
        g.finish();
        g
    }

    fn ancestors_not_done(&self, v: u32, done: &BTreeSet<u32>) -> BTreeSet<u32> {
        let mut out = BTreeSet::new();
        let mut stack = vec![v];
        while let Some(x) = stack.pop() {
            if done.contains(&x) || !out.insert(x) {
                continue;
            }
            stack.extend(self.parents[x as usize].iter().copied());
        }
        out
    }
}

type Block = BTreeMap<u32, (u64, u64)>;

/// Recompute every package from scratch before each pick.
pub(super) fn reference_blocks(pool: &TestPool, cfg: &MempoolConfig) -> Vec<Block> {
    let limit = u64::from(cfg.max_block_weight - cfg.coinbase_reserved_weight);
    let mut done = BTreeSet::new();
    let mut blocks = Vec::new();
    for b in 0..cfg.max_projected_blocks {
        let cap = if b + 1 == cfg.max_projected_blocks {
            u64::MAX
        } else {
            limit
        };
        let block = fill_block(pool, &mut done, cap);
        if !block.is_empty() {
            blocks.push(block);
        }
    }
    blocks
}

fn fill_block(pool: &TestPool, done: &mut BTreeSet<u32>, cap: u64) -> Block {
    let mut block = Block::new();
    let mut weight = 0u64;
    loop {
        let mut cands: Vec<(u32, BTreeSet<u32>, u64, u64, u64)> = (0..pool.fee.len() as u32)
            .filter(|v| !done.contains(v))
            .map(|v| {
                let anc = pool.ancestors_not_done(v, done);
                let fee = anc.iter().map(|&a| pool.fee[a as usize]).sum();
                let vs = anc
                    .iter()
                    .map(|&a| u64::from(pool.vsize[a as usize].max(1)))
                    .sum();
                let w = anc
                    .iter()
                    .map(|&a| u64::from(pool.weight[a as usize]))
                    .sum();
                (v, anc, fee, vs, w)
            })
            .collect();
        cands.sort_by(|a, b| {
            let lhs = u128::from(a.2) * u128::from(b.3);
            let rhs = u128::from(b.2) * u128::from(a.3);
            rhs.cmp(&lhs).then(a.0.cmp(&b.0))
        });
        let Some((_, anc, fee, vs, w)) = cands.into_iter().find(|c| weight + c.4 <= cap) else {
            return block;
        };
        weight += w;
        for a in anc {
            done.insert(a);
            block.insert(a, (fee, vs));
        }
    }
}

/// The production selector's output in the same shape.
pub(super) fn actual_blocks(pool: &TestPool, cfg: &MempoolConfig) -> Vec<Block> {
    select_blocks(&pool.graph(), cfg)
        .into_iter()
        .map(|picks| {
            picks
                .into_iter()
                .map(|p| (p.idx, (p.pkg_fee, p.pkg_vsize)))
                .collect()
        })
        .collect()
}
