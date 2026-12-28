//! Money-flow layout: a column per hop from the root, rows ordered so that edges cross as
//! little as possible and children line up beside their parents.

use crate::topology::Topology;

/// Vertical distance between neighbouring rows, in spring lengths.
const ROW_GAP: f32 = 0.6;
/// Column distance never drops below this many spring lengths.
const MIN_COLUMN_GAP: f32 = 5.0;
const SWEEPS: usize = 6;

/// Target position of every node; `aspect` is the stage's width / height.
pub(crate) fn targets(topo: &Topology, length: f32, aspect: f32) -> Vec<(f32, f32)> {
    let n = topo.parent.len();
    if n == 0 {
        return Vec::new();
    }
    let columns = columns(topo);
    let gap = length * ROW_GAP;
    let mut y = vec![0.0; n];
    for column in &columns {
        for (row, &id) in column.iter().enumerate() {
            y[id as usize] = (row as f32 - column.len() as f32 * 0.5) * gap;
        }
    }
    relax(topo, &columns, gap, &mut y);
    place(topo, &columns, length, aspect, &y)
}

/// Nodes per depth, in depth-first order of the spanning forest (crossing free for trees).
fn columns(topo: &Topology) -> Vec<Vec<u32>> {
    let low = topo.depth.iter().copied().min().unwrap_or(0);
    let high = topo.depth.iter().copied().max().unwrap_or(0);
    let mut columns = vec![Vec::new(); (high - low + 1) as usize];
    let children = topo.children();
    let roots = topo
        .order
        .iter()
        .filter(|&&id| topo.parent[id as usize] == crate::topology::ROOT);
    let mut stack: Vec<u32> = roots.copied().collect();
    stack.reverse();
    while let Some(id) = stack.pop() {
        columns[(topo.depth[id as usize] - low) as usize].push(id);
        stack.extend(children[id as usize].iter().rev());
    }
    columns
}

/// Alternates sweeps towards the neighbours on the left and on the right.
fn relax(topo: &Topology, columns: &[Vec<u32>], gap: f32, y: &mut [f32]) {
    for sweep in 0..SWEEPS {
        let towards: i32 = if sweep % 2 == 0 { 1 } else { -1 };
        for k in 0..columns.len() {
            let k = if towards < 0 {
                k
            } else {
                columns.len() - 1 - k
            };
            align_column(topo, &columns[k], towards, gap, y);
        }
    }
    for column in columns {
        align_column(topo, column, -1, gap, y);
    }
}

/// Moves a column towards the mean of its neighbours at depth `+side`, keeping its order.
fn align_column(topo: &Topology, column: &[u32], side: i32, gap: f32, y: &mut [f32]) {
    let desired: Vec<f32> = column
        .iter()
        .map(|&id| {
            let depth = topo.depth[id as usize] + side;
            let ys = topo
                .neighbours(id as usize)
                .iter()
                .filter(|(to, _)| topo.depth[*to as usize] == depth);
            let (sum, count) = ys.fold((0.0, 0), |(s, c), (to, _)| (s + y[*to as usize], c + 1));
            if count == 0 {
                y[id as usize]
            } else {
                sum / count as f32
            }
        })
        .collect();
    for (&id, value) in column.iter().zip(separate(&desired, gap)) {
        y[id as usize] = value;
    }
}

/// Least-squares positions closest to `desired` that keep the order and are `gap` apart
/// (pool adjacent violators).
fn separate(desired: &[f32], gap: f32) -> Vec<f32> {
    let mut blocks: Vec<(f32, u32)> = Vec::with_capacity(desired.len());
    for (i, &want) in desired.iter().enumerate() {
        let mut block = (want - i as f32 * gap, 1u32);
        while let Some(&(sum, count)) = blocks.last() {
            if sum / count as f32 <= block.0 / block.1 as f32 {
                break;
            }
            block = (block.0 + sum, block.1 + count);
            blocks.pop();
        }
        blocks.push(block);
    }
    let means = blocks
        .iter()
        .flat_map(|&(sum, count)| std::iter::repeat_n(sum / count as f32, count as usize));
    means
        .enumerate()
        .map(|(i, mean)| mean + i as f32 * gap)
        .collect()
}

fn place(
    topo: &Topology,
    columns: &[Vec<u32>],
    length: f32,
    aspect: f32,
    y: &[f32],
) -> Vec<(f32, f32)> {
    let top = y.iter().fold(f32::MAX, |m, &v| m.min(v));
    let bottom = y.iter().fold(f32::MIN, |m, &v| m.max(v));
    let spans = columns.len().saturating_sub(1).max(1) as f32;
    let step = ((bottom - top) * aspect / spans).max(length * MIN_COLUMN_GAP);
    let low = topo.depth.iter().copied().min().unwrap_or(0);
    let mid = low as f32 + (columns.len() - 1) as f32 * 0.5;
    let centre = (top + bottom) * 0.5;
    y.iter()
        .zip(&topo.depth)
        .map(|(&y, &depth)| ((depth as f32 - mid) * step, y - centre))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separate_keeps_order_and_minimum_gap() {
        let out = separate(&[5.0, 0.0, 0.0, 100.0], 10.0);
        assert!(
            out.windows(2).all(|w| w[1] - w[0] >= 10.0 - 1e-4),
            "{out:?}"
        );
        assert!((out[0] + out[1] + out[2] - 5.0).abs() < 1e-3);
        assert_eq!(out[3], 100.0);
    }

    #[test]
    fn columns_follow_edge_direction_from_the_root() {
        let topo = Topology::build(4, &[0, 1, 3], &[1, 2, 0]);
        let at = targets(&topo, 10.0, 1.5);
        assert!(at[3].0 < at[0].0 && at[0].0 < at[1].0 && at[1].0 < at[2].0);
        assert!(targets(&Topology::build(0, &[], &[]), 10.0, 1.0).is_empty());
    }
}
