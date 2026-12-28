//! Bubble sizes and the in-place updates of a map that is already on screen.

use crate::scene::{Scene, GROWTH_WARMTH};
use crate::style::{bubble_radius, hub_radius, FLAG_HIDDEN, FLAG_HUB, NONE_ID};

/// Share of the remaining size a bubble covers per frame.
const GROW_EASE: f32 = 0.18;
/// Radius differences below this (world units) are closed at once.
const GROWN: f32 = 0.25;
/// A newcomer of a held map starts at this share of its size.
const BORN: f32 = 0.2;
/// Sides fit below this factor; clusters are numbered above it.
const SIDE_CODES: u32 = 8;

impl Scene {
    /// Radius a bubble is heading for.
    fn wanted_radius(&self, id: usize) -> f32 {
        let node = &self.nodes[id];
        if node.flags & FLAG_HIDDEN != 0 {
            0.0
        } else if node.flags & FLAG_HUB != 0 {
            hub_radius(node.value, self.largest_other)
        } else {
            bubble_radius(node.value, self.largest_other)
        }
    }

    fn give_radius(&mut self, id: usize, radius: f32) {
        self.nodes[id].radius = radius;
        // Every id below the node count is known to the layout.
        let _known = self.layout.set_radius(id as u32, radius);
    }

    /// Recomputes the sizes. Nodes from `first_new` on are new; in a held map they start small
    /// and every other change is left to [`Scene::grow`].
    pub(crate) fn size_bubbles(&mut self, first_new: usize) {
        self.largest_value = self.nodes.iter().map(|n| n.value).fold(0.0, f64::max);
        self.largest_other = self
            .nodes
            .iter()
            .filter(|n| n.flags & (FLAG_HUB | FLAG_HIDDEN) == 0)
            .map(|n| n.value)
            .fold(0.0, f64::max);
        for id in 0..self.nodes.len() {
            let wanted = self.wanted_radius(id);
            if !self.held || self.reduced_motion {
                self.give_radius(id, wanted);
            } else if id >= first_new {
                self.give_radius(id, wanted * BORN);
            }
        }
    }

    /// Moves every bubble one frame towards its size; true while some are still changing.
    pub(crate) fn grow(&mut self) -> bool {
        if !self.held {
            return false;
        }
        let mut growing = false;
        for id in 0..self.nodes.len() {
            let (now, wanted) = (self.nodes[id].radius, self.wanted_radius(id));
            if now == wanted {
                continue;
            }
            let gap = wanted - now;
            let next = if gap.abs() < GROWN {
                wanted
            } else {
                now + gap * GROW_EASE
            };
            self.give_radius(id, next);
            growing = true;
        }
        if growing {
            self.layout.warm(GROWTH_WARMTH);
            self.dirty.nodes = true;
        }
        growing
    }

    /// Keeps the nodes where they are from now on (until the arrangement is changed).
    pub(crate) fn hold(&mut self) {
        self.held = true;
        self.layout.hold();
    }

    /// Takes over new values for known nodes.
    pub(crate) fn set_values(&mut self, ids: &[u32], values: &[f64]) {
        for (&id, &value) in ids.iter().zip(values) {
            if let Some(node) = self.nodes.get_mut(id as usize) {
                node.value = value;
            }
        }
        self.size_bubbles(self.nodes.len());
        self.dirty.nodes = true;
    }

    /// Drops every link, before the current set is added again.
    pub(crate) fn clear_edges(&mut self) {
        self.edges.clear();
        self.largest_edge = 0.0;
        self.layout.clear_edges();
        self.dirty.edges = true;
    }

    /// Bubbles are kept together by cluster within their side of the map.
    pub(crate) fn regroup(&mut self, id: u32) {
        let node = &self.nodes[id as usize];
        let (side, cluster) = (u32::from(node.side), node.cluster);
        let group = match (side, cluster) {
            (0, _) => cluster,
            (_, NONE_ID) => side,
            _ => cluster.saturating_add(1).saturating_mul(SIDE_CODES) + side,
        };
        // The id was checked by the caller.
        let _known = self.layout.set_group(id, group);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::testing::{chain, settle};

    #[test]
    fn a_held_map_grows_newcomers_and_changes_sizes_gradually() {
        let mut scene = chain(4);
        scene.set_mode(2);
        settle(&mut scene);
        scene.hold();
        scene.add_nodes(&[0], &[0], &[1.0e8], &[0]);
        let born = scene.nodes[4].radius;
        scene.set_values(&[0], &[1.0e6]);
        assert!(born > 0.0 && born < scene.wanted_radius(4));
        assert!(scene.nodes[0].radius > scene.wanted_radius(0));
        settle(&mut scene);
        assert_eq!(scene.nodes[4].radius, scene.wanted_radius(4));
        assert_eq!(scene.nodes[0].radius, scene.wanted_radius(0));
    }

    #[test]
    fn hidden_nodes_take_no_room_and_cannot_be_picked() {
        let mut scene = chain(3);
        scene.set_mode(2);
        scene.update_nodes(&[1], &[FLAG_HIDDEN], &[f32::NAN], &[NONE_ID]);
        settle(&mut scene);
        assert_eq!(scene.radius_of(1), 0.0);
        let (x, y) = scene.node_screen_xy(1).expect("placed");
        assert_ne!(scene.pick(x, y), 1);
    }

    #[test]
    fn links_can_be_replaced() {
        let mut scene = chain(3);
        scene.clear_edges();
        assert_eq!(scene.edge_count(), 0);
        scene.add_edges(&[0], &[2], &[5.0], &[2]);
        assert!(scene.edges[0].shared);
    }
}
