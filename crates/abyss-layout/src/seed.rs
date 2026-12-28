//! Planar starting positions: every subtree gets an angular wedge fanned around its parent,
//! leaves sit in short rings and branches reach further out the more they carry.

use crate::topology::{Topology, ROOT};

const TAU: f32 = std::f32::consts::TAU;
/// Extra length of a branch edge per unit of `sqrt(subtree) - 1`, in spring lengths.
const BRANCH_REACH: f32 = 3.2;
/// Leaves alternate over this many per ring before a further ring is started.
const LEAVES_PER_RING: usize = 14;
/// Radial distance between two leaf rings, in spring lengths.
const RING_STEP: f32 = 0.55;
/// A child may fan its own children over this multiple of the wedge it was given.
const ARC_GROWTH: f32 = 3.0;
const MIN_ARC: f32 = 0.9;
const MAX_ARC: f32 = TAU * 0.78;
/// Wedge weight exponent: below 1 so that leaf bunches keep some room next to big branches.
const WEIGHT_EXPONENT: f32 = 0.8;
/// Spacing of separate components, in spring lengths per `sqrt(size)`.
const COMPONENT_REACH: f32 = 2.0;

/// Target length of the tree edge above a node whose subtree holds `size` nodes.
pub(crate) fn reach(length: f32, size: u32) -> f32 {
    length * (1.0 + BRANCH_REACH * ((size as f32).sqrt() - 1.0))
}

/// The angle a node points in (away from its parent) and the arc its children may use.
#[derive(Debug, Clone, Copy)]
struct Fan {
    heading: f32,
    arc: f32,
}

/// Positions of every node, component roots spread so they do not overlap.
pub(crate) fn radial(topo: &Topology, length: f32) -> Vec<(f32, f32)> {
    let n = topo.parent.len();
    let children = topo.children();
    let mut at = vec![(0.0, 0.0); n];
    let mut fans = vec![
        Fan {
            heading: 0.0,
            arc: TAU
        };
        n
    ];
    place_roots(topo, length, &mut at);
    for &id in &topo.order {
        place_children(
            topo,
            &children[id as usize],
            id as usize,
            length,
            &mut at,
            &mut fans,
        );
    }
    at
}

fn place_roots(topo: &Topology, length: f32, at: &mut [(f32, f32)]) {
    let roots = topo
        .order
        .iter()
        .filter(|&&id| topo.parent[id as usize] == ROOT);
    let mut area = 0.0f32;
    for (i, &id) in roots.enumerate() {
        let radius = COMPONENT_REACH * length * (topo.size[id as usize] as f32).sqrt();
        let distance = if i == 0 { 0.0 } else { area.sqrt() + radius };
        let angle = i as f32 * GOLDEN_ANGLE;
        at[id as usize] = (angle.cos() * distance, angle.sin() * distance);
        area += radius * radius;
    }
}

const GOLDEN_ANGLE: f32 = 2.399_963_1;

fn weight(topo: &Topology, id: u32) -> f32 {
    (topo.size[id as usize] as f32).powf(WEIGHT_EXPONENT)
}

fn place_children(
    topo: &Topology,
    children: &[u32],
    parent: usize,
    length: f32,
    at: &mut [(f32, f32)],
    fans: &mut [Fan],
) {
    let total: f32 = children.iter().map(|&c| weight(topo, c)).sum();
    let fan = fans[parent];
    let mut from = fan.heading - fan.arc * 0.5;
    let leaves = children
        .iter()
        .filter(|&&c| topo.size[c as usize] == 1)
        .count();
    let rings = leaves.div_ceil(LEAVES_PER_RING).max(1);
    let mut leaf = 0;
    for &child in children {
        let wedge = fan.arc * weight(topo, child) / total;
        let heading = from + wedge * 0.5;
        from += wedge;
        let c = child as usize;
        let mut distance = reach(length, topo.size[c]);
        if topo.size[c] == 1 {
            distance *= 1.0 + RING_STEP * (leaf % rings) as f32;
            leaf += 1;
        }
        at[c] = (
            at[parent].0 + heading.cos() * distance,
            at[parent].1 + heading.sin() * distance,
        );
        fans[c] = Fan {
            heading,
            arc: (wedge * ARC_GROWTH).clamp(MIN_ARC, MAX_ARC),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_children_apart_and_branches_further_than_leaves() {
        let topo = Topology::build(6, &[0, 0, 2, 2, 2], &[1, 2, 3, 4, 5]);
        let at = radial(&topo, 10.0);
        let from_root = |i: usize| at[i].0.hypot(at[i].1);
        assert!(from_root(2) > from_root(1));
        assert!((at[3].0 - at[4].0).hypot(at[3].1 - at[4].1) > 1.0);
    }

    #[test]
    fn separate_components_do_not_share_a_centre() {
        let topo = Topology::build(4, &[0, 2], &[1, 3]);
        let at = radial(&topo, 10.0);
        assert!((at[0].0 - at[2].0).hypot(at[0].1 - at[2].1) > 20.0);
    }
}
