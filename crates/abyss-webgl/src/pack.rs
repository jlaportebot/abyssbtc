//! Turns the scene into the instance buffers the GPU draws.

use crate::scene::{ColorMode, Edge, Node, Scene};
use crate::style::{
    dot_radius, edge_width, flow_width, pack_node, slot, EdgeInstance, DASHED_WIDTH_PX,
    FLAG_HIDDEN, FLAG_HUB, FLAG_LIT, GROUP_HUES, NONE_ID,
};
use abyss_layout::Mode;
use std::collections::BTreeMap;

/// Edges are this much more transparent between bubbles, which already show the grouping.
const BUBBLE_EDGE_ALPHA: f32 = 0.55;
/// Above this many edges they fade, down to `DENSEST_EDGE_ALPHA`.
const DENSE_EDGES: usize = 200;
const DENSEST_EDGE_ALPHA: f32 = 0.6;
/// Opacity of the coloured links of a directed map, and of co-spend links.
const FLOW_ALPHA: f32 = 0.6;
const SHARED_ALPHA: f32 = 0.9;

/// Rank by size of the largest clusters, the only ones that get a hue.
fn cluster_ranks(nodes: &[Node]) -> BTreeMap<u32, usize> {
    let mut sizes = BTreeMap::<u32, usize>::new();
    for node in nodes.iter().filter(|n| n.cluster != NONE_ID) {
        *sizes.entry(node.cluster).or_default() += 1;
    }
    let mut by_size: Vec<(u32, usize)> = sizes.into_iter().collect();
    by_size.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    by_size
        .into_iter()
        .take(GROUP_HUES)
        .enumerate()
        .map(|(rank, (id, _))| (id, rank))
        .collect()
}

/// Opacity factor of the edges: many of them, or bubbles underneath, call for less ink.
fn edge_fade(mode: Mode, edges: usize) -> f32 {
    if mode == Mode::Bubble {
        return BUBBLE_EDGE_ALPHA;
    }
    (DENSE_EDGES as f32 / edges.max(1) as f32)
        .sqrt()
        .clamp(DENSEST_EDGE_ALPHA, 1.0)
}

impl Scene {
    /// Radius of a node in the units of the current mode: world in bubble mode, else CSS px.
    pub(crate) fn radius_of(&self, id: usize) -> f32 {
        let node = &self.nodes[id];
        match self.mode() {
            Mode::Bubble => node.radius,
            _ if node.flags & FLAG_HIDDEN != 0 => 0.0,
            Mode::Organic | Mode::Flow => dot_radius(node.value, self.largest_value),
        }
    }

    /// True when the map is about one node, whose links then have a direction.
    pub(crate) fn directed(&self) -> bool {
        self.nodes.iter().any(|n| n.flags & FLAG_HUB != 0)
    }

    /// Colour and width of a link: dashed when co-spent, coloured by direction at the hub.
    fn edge_style(&self, edge: &Edge, fade: f32) -> ([u8; 4], f32) {
        let with_alpha = |index: usize, alpha: f32| {
            let mut rgba = self.palette.get(index);
            rgba[3] = (f32::from(rgba[3]) * alpha) as u8;
            rgba
        };
        if edge.shared {
            return (
                with_alpha(slot::FRONTIER_RING, SHARED_ALPHA),
                DASHED_WIDTH_PX,
            );
        }
        let hub = |id: u32| self.nodes[id as usize].flags & FLAG_HUB != 0;
        let toward = match (hub(edge.src), hub(edge.dst)) {
            (false, true) => Some(slot::IN),
            (true, false) => Some(slot::OUT),
            _ => None,
        };
        if let Some(index) = toward {
            let width = flow_width(edge.value, self.largest_edge);
            return (with_alpha(index, FLOW_ALPHA), width);
        }
        let mut rgba = self.palette.edge(edge.change);
        rgba[3] = (f32::from(rgba[3]) * fade) as u8;
        (rgba, edge_width(edge.value))
    }

    fn color_of(&self, node: &Node, ranks: &BTreeMap<u32, usize>) -> [u8; 4] {
        if node.color[3] != 0 {
            return node.color;
        }
        match self.color_mode() {
            ColorMode::Kind => self.palette.kind(node.kind, node.flags),
            ColorMode::Taint => self.palette.taint(node.taint),
            ColorMode::Cluster => self.palette.group(ranks.get(&node.cluster).copied()),
        }
    }

    /// Which nodes stay bright while one is highlighted.
    fn lit(&self) -> Vec<bool> {
        let mut lit = vec![false; self.nodes.len()];
        let Ok(focus) = u32::try_from(self.focus()) else {
            return lit;
        };
        lit[focus as usize] = true;
        for edge in &self.edges {
            if edge.src == focus || edge.dst == focus {
                lit[edge.src as usize] = true;
                lit[edge.dst as usize] = true;
            }
        }
        lit
    }

    /// Repacks the instance buffers that are dirty, reusing their capacity.
    pub(crate) fn pack(&mut self) {
        if self.dirty.nodes {
            self.pack_nodes();
        }
        // Edges carry their target's radius, which changes with the node buffer's.
        if self.dirty.edges || self.dirty.nodes {
            self.pack_edges();
            self.dirty.edges = true;
        }
    }

    fn pack_nodes(&mut self) {
        let ranks = cluster_ranks(&self.nodes);
        let lit = self.lit();
        let mut out = std::mem::take(&mut self.node_bytes);
        out.clear();
        for (i, node) in self.nodes.iter().enumerate() {
            let flags = node.flags | if lit[i] { FLAG_LIT } else { 0 };
            pack_node(
                &mut out,
                i as u32,
                self.radius_of(i),
                self.color_of(node, &ranks),
                flags,
            );
        }
        self.node_bytes = out;
    }

    fn pack_edges(&mut self) {
        let fade = edge_fade(self.mode(), self.edges.len());
        let mut out = std::mem::take(&mut self.edge_bytes);
        out.clear();
        for edge in &self.edges {
            let (rgba, width) = self.edge_style(edge, fade);
            let instance = EdgeInstance {
                src: edge.src,
                dst: edge.dst,
                width,
                rgba,
                target_radius: self.radius_of(edge.dst as usize),
            };
            instance.pack(&mut out);
        }
        self.edge_bytes = out;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::testing::chain;
    use crate::style::{slot, EDGE_INSTANCE_BYTES, NODE_INSTANCE_BYTES};

    fn color_at(scene: &Scene, id: usize) -> [u8; 4] {
        let at = id * NODE_INSTANCE_BYTES + 8;
        scene.node_bytes[at..at + 4].try_into().expect("four bytes")
    }

    #[test]
    fn packs_one_instance_per_node_and_edge() {
        let mut scene = chain(6);
        scene.pack();
        assert_eq!(scene.node_bytes.len(), 6 * NODE_INSTANCE_BYTES);
        assert_eq!(scene.edge_bytes.len(), 5 * EDGE_INSTANCE_BYTES);
    }

    #[test]
    fn page_colour_wins_until_it_is_cleared() {
        let mut scene = chain(3);
        scene.set_node_colors(&[1, 9], &[1, 2, 3, 255, 4, 4, 4, 4]);
        scene.pack();
        assert_eq!(color_at(&scene, 1), [1, 2, 3, 255]);
        scene.set_node_colors(&[1], &[0; 4]);
        scene.pack();
        assert_eq!(color_at(&scene, 1), scene.palette.get(slot::TX));
    }

    #[test]
    fn only_the_largest_clusters_get_a_hue() {
        let mut scene = chain(10);
        let ids: Vec<u32> = (0..10).collect();
        let clusters = [1, 1, 1, 1, 2, 2, 2, 3, 3, 4];
        scene.update_nodes(&ids, &[0; 10], &[f32::NAN; 10], &clusters);
        scene.set_color_mode(2);
        scene.pack();
        assert_eq!(color_at(&scene, 0), scene.palette.get(slot::GROUP_FIRST));
        assert_eq!(
            color_at(&scene, 4),
            scene.palette.get(slot::GROUP_FIRST + 1)
        );
        assert_eq!(color_at(&scene, 9), scene.palette.get(slot::NEUTRAL));
    }

    #[test]
    fn highlight_lights_the_node_and_its_neighbours() {
        let mut scene = chain(5);
        scene.set_highlight(2);
        assert_eq!(scene.lit(), vec![false, true, true, true, false]);
        scene.set_highlight(-1);
        assert_eq!(scene.lit(), vec![false; 5]);
    }

    #[test]
    fn links_of_a_directed_map_take_the_colour_of_their_direction() {
        let mut scene = chain(3);
        assert!(!scene.directed());
        scene.update_nodes(&[1], &[FLAG_HUB], &[f32::NAN], &[NONE_ID]);
        assert!(scene.directed());
        let rgb = |scene: &Scene, i: usize| scene.edge_style(&scene.edges[i], 1.0).0[..3].to_vec();
        assert_eq!(rgb(&scene, 0), scene.palette.get(slot::IN)[..3]);
        assert_eq!(rgb(&scene, 1), scene.palette.get(slot::OUT)[..3]);
    }

    #[test]
    fn many_edges_and_bubbles_use_less_ink() {
        assert_eq!(edge_fade(Mode::Flow, 10), 1.0);
        assert!(edge_fade(Mode::Flow, 500) < 1.0);
        assert_eq!(edge_fade(Mode::Organic, 100_000), DENSEST_EDGE_ALPHA);
        assert_eq!(edge_fade(Mode::Bubble, 1), BUBBLE_EDGE_ALPHA);
    }

    #[test]
    fn repacking_after_a_style_change_reuses_capacity() {
        let mut scene = chain(300);
        scene.pack();
        let caps = (scene.node_bytes.capacity(), scene.edge_bytes.capacity());
        for mode in [1, 2, 0, 1] {
            scene.set_color_mode(mode);
            scene.pack();
        }
        assert_eq!(
            caps,
            (scene.node_bytes.capacity(), scene.edge_bytes.capacity())
        );
    }
}
