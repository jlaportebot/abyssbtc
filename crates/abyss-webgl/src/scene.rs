//! Renderer-independent graph state: the layout, per-node and per-edge data and the camera.
//! Packing lives in `pack`, pointer and keyboard interaction in `interact`.

use crate::camera::Camera;
use crate::style::{node_mass, Palette, FLAG_PINNED, NONE_ID};
use abyss_layout::{Layout, Mode, Params, Side};

const SETTLE_EPSILON: f32 = 1.0e-6;
const SMALL_GRAPH_NODES: usize = 1_000;
const MEDIUM_GRAPH_NODES: usize = 3_000;
const STEPS_SMALL: usize = 3;
const STEPS_MEDIUM: usize = 2;
const STEPS_LARGE: usize = 1;
const CHANGE_EDGE_STRENGTH: f32 = 0.6;
const DEFAULT_EDGE_STRENGTH: f32 = 1.0;
/// Temperature after nodes were regrouped or resized, enough to close the gaps.
/// Link codes of `add_edges`: 0 is a payment.
pub(crate) const LINK_CHANGE: u8 = 1;
pub(crate) const LINK_SHARED: u8 = 2;
const REGROUP_WARMTH: f32 = 0.5;
/// Temperature kept while bubbles of a held map change size, so that neighbours make room.
pub(crate) const GROWTH_WARMTH: f32 = 0.06;

/// Duration of a frame at full speed; a later frame runs proportionally more layout steps, so
/// that settling takes about as long on a slow GPU as on a fast one.
const FRAME_MS: f32 = 1_000.0 / 60.0;
/// Most frames' worth of steps one frame makes up, for small, medium and large graphs.
const CATCH_UP: [f32; 3] = [8.0, 4.0, 2.0];

/// Layout steps for a frame that came `elapsed_ms` after the previous one.
pub(crate) fn steps_for(nodes: usize, elapsed_ms: f32) -> usize {
    let limit = match nodes {
        n if n <= SMALL_GRAPH_NODES => CATCH_UP[0],
        n if n <= MEDIUM_GRAPH_NODES => CATCH_UP[1],
        _ => CATCH_UP[2],
    };
    let late = (elapsed_ms / FRAME_MS).round();
    let frames = if late.is_finite() {
        late.clamp(1.0, limit)
    } else {
        1.0
    };
    steps_per_frame(nodes) * frames as usize
}

/// How many layout iterations to run per drawn frame for a graph of `nodes` nodes.
pub(crate) fn steps_per_frame(nodes: usize) -> usize {
    if nodes <= SMALL_GRAPH_NODES {
        STEPS_SMALL
    } else if nodes <= MEDIUM_GRAPH_NODES {
        STEPS_MEDIUM
    } else {
        STEPS_LARGE
    }
}

/// What colours the nodes that have no colour of their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ColorMode {
    #[default]
    Kind,
    Taint,
    Cluster,
}

impl ColorMode {
    pub(crate) fn from_u8(mode: u8) -> Self {
        match mode {
            1 => Self::Taint,
            2 => Self::Cluster,
            _ => Self::Kind,
        }
    }
}

fn mode_from_u8(mode: u8) -> Mode {
    match mode {
        1 => Mode::Flow,
        2 => Mode::Bubble,
        _ => Mode::Organic,
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Node {
    pub kind: u8,
    pub flags: u32,
    pub value: f64,
    pub taint: f32,
    pub cluster: u32,
    /// Colour chosen by the page; alpha 0 = none.
    pub color: [u8; 4],
    /// Bubble radius shown now (world units).
    pub radius: f32,
    /// Side code of the bubble map, 0 = none.
    pub side: u8,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Edge {
    pub src: u32,
    pub dst: u32,
    pub value: f64,
    pub change: bool,
    /// Both ends were inputs of one transaction: a dashed line, not a payment.
    pub shared: bool,
}

/// Which GPU buffers no longer match the scene.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Dirty {
    pub nodes: bool,
    pub edges: bool,
    pub positions: bool,
}

impl Dirty {
    pub(crate) const ALL: Self = Self {
        nodes: true,
        edges: true,
        positions: true,
    };
}

pub(crate) struct Scene {
    pub(crate) layout: Layout,
    pub(crate) nodes: Vec<Node>,
    pub(crate) edges: Vec<Edge>,
    /// The camera being drawn and the one it is easing towards.
    pub(crate) camera: Camera,
    pub(crate) target: Camera,
    pub(crate) palette: Palette,
    pub(crate) dirty: Dirty,
    pub(crate) largest_value: f64,
    pub(crate) largest_edge: f64,
    pub(crate) highlight: i32,
    pub(crate) selected: i32,
    pub(crate) dragging: Option<u32>,
    pub(crate) auto_fit: bool,
    pub(crate) reduced_motion: bool,
    /// The map is being updated in place: sizes change gradually, places are kept.
    pub(crate) held: bool,
    /// Largest value of a node other than the hub.
    pub(crate) largest_other: f64,
    color_mode: ColorMode,
    dpr: f32,
    pub(crate) node_bytes: Vec<u8>,
    pub(crate) edge_bytes: Vec<u8>,
}

impl Scene {
    pub(crate) fn new() -> Self {
        Self {
            layout: Layout::new(Params::default()),
            nodes: Vec::new(),
            edges: Vec::new(),
            camera: Camera::new(1.0, 1.0),
            target: Camera::new(1.0, 1.0),
            palette: Palette::default(),
            dirty: Dirty::default(),
            largest_value: 0.0,
            largest_edge: 0.0,
            highlight: -1,
            selected: -1,
            dragging: None,
            auto_fit: true,
            reduced_motion: false,
            held: false,
            largest_other: 0.0,
            color_mode: ColorMode::Kind,
            dpr: 1.0,
            node_bytes: Vec::new(),
            edge_bytes: Vec::new(),
        }
    }

    pub(crate) fn node_count(&self) -> u32 {
        self.nodes.len() as u32
    }

    pub(crate) fn edge_count(&self) -> u32 {
        self.edges.len() as u32
    }

    pub(crate) fn alpha(&self) -> f32 {
        self.layout.alpha()
    }

    pub(crate) fn mode(&self) -> Mode {
        self.layout.params().mode
    }

    pub(crate) fn color_mode(&self) -> ColorMode {
        self.color_mode
    }

    pub(crate) fn dpr(&self) -> f32 {
        self.dpr
    }

    /// Appends nodes; the arrays are truncated to the shortest length.
    pub(crate) fn add_nodes(&mut self, kinds: &[u8], flags: &[u32], values: &[f64], near: &[u32]) {
        let count = kinds.len().min(flags.len()).min(values.len());
        let first = self.nodes.len() as u32;
        for i in 0..count {
            let near_id = near.get(i).copied().filter(|&n| n != NONE_ID);
            let mass = node_mass(values[i]);
            let added = self
                .layout
                .add_node(mass, near_id)
                .or_else(|_| self.layout.add_node(mass, None));
            if added.is_err() {
                break;
            }
            self.nodes.push(Node {
                kind: kinds[i],
                flags: flags[i],
                value: values[i],
                taint: f32::NAN,
                cluster: NONE_ID,
                color: [0; 4],
                radius: 0.0,
                side: 0,
            });
        }
        self.size_bubbles(first as usize);
        self.dirty = Dirty::ALL;
    }

    /// Updates flags, taint and cluster of already known nodes (unknown ids are ignored).
    pub(crate) fn update_nodes(
        &mut self,
        ids: &[u32],
        flags: &[u32],
        taint: &[f32],
        cluster: &[u32],
    ) {
        let mut regrouped = false;
        for (i, &id) in ids.iter().enumerate() {
            let Some(node) = self.nodes.get_mut(id as usize) else {
                continue;
            };
            let pinned = node.flags & FLAG_PINNED;
            node.flags = flags.get(i).map_or(node.flags, |&f| f | pinned);
            node.taint = taint.get(i).copied().unwrap_or(f32::NAN);
            let group = cluster.get(i).copied().unwrap_or(NONE_ID);
            regrouped |= node.cluster != group;
            node.cluster = group;
            self.regroup(id);
        }
        self.size_bubbles(self.nodes.len());
        if regrouped && self.mode() == Mode::Bubble {
            self.layout.warm(REGROUP_WARMTH);
        }
        self.dirty.nodes = true;
    }

    /// Sets per-node colours from `rgba` quadruples; alpha 0 returns a node to the colour mode.
    pub(crate) fn set_node_colors(&mut self, ids: &[u32], rgba: &[u8]) {
        for (&id, bytes) in ids.iter().zip(rgba.chunks_exact(4)) {
            if let Some(node) = self.nodes.get_mut(id as usize) {
                node.color.copy_from_slice(bytes);
            }
        }
        self.dirty.nodes = true;
    }

    /// Sides of the bubble map: 0 none, 1 before, 2 after, 3 beside, 4 centre. A sided node is
    /// grouped with the others of its side.
    pub(crate) fn set_sides(&mut self, ids: &[u32], sides: &[u8]) {
        for (&id, &code) in ids.iter().zip(sides) {
            let side = match code {
                1 => Side::Before,
                2 => Side::After,
                3 => Side::Beside,
                4 => Side::Centre,
                _ => Side::None,
            };
            // Unknown ids are ignored, as for every other per-node update.
            let _known = self.layout.set_side(id, side);
            if let Some(node) = self.nodes.get_mut(id as usize) {
                node.side = if side == Side::None { 0 } else { code };
                self.regroup(id);
            }
        }
    }

    /// Appends edges whose endpoints exist; self loops and unknown endpoints are skipped.
    pub(crate) fn add_edges(&mut self, src: &[u32], dst: &[u32], values: &[f64], change: &[u8]) {
        let count = src.len().min(dst.len()).min(values.len());
        for i in 0..count {
            let is_change = change.get(i).is_some_and(|&c| c == LINK_CHANGE);
            let dashed = change.get(i).is_some_and(|&c| c == LINK_SHARED);
            let strength = if is_change {
                CHANGE_EDGE_STRENGTH
            } else {
                DEFAULT_EDGE_STRENGTH
            };
            if self.layout.add_edge(src[i], dst[i], strength).is_err() {
                continue;
            }
            self.largest_edge = self.largest_edge.max(values[i]);
            self.edges.push(Edge {
                src: src[i],
                dst: dst[i],
                value: values[i],
                change: is_change,
                shared: dashed,
            });
        }
        self.dirty.edges = true;
    }

    fn is_hot(&self) -> bool {
        !self.nodes.is_empty()
            && self.layout.alpha() > self.layout.params().alpha_min + SETTLE_EPSILON
    }

    /// Steps the layout while it is hot and eases the camera; true while more frames are needed.
    pub(crate) fn advance(&mut self, elapsed_ms: f32) -> bool {
        let growing = self.grow();
        if self.is_hot() {
            for _ in 0..steps_for(self.nodes.len(), elapsed_ms) {
                self.layout.step();
            }
            self.dirty.positions = true;
            if self.auto_fit {
                self.refit();
            }
        }
        let moving = self.move_camera();
        self.is_hot() || moving || growing
    }

    fn move_camera(&mut self) -> bool {
        if self.reduced_motion {
            self.camera = self.target;
            return false;
        }
        self.camera.ease_towards(&self.target)
    }

    pub(crate) fn resize(&mut self, css_width: f32, css_height: f32, dpr: f32) {
        let sane = |v: f32| if v.is_finite() { v.max(1.0) } else { 1.0 };
        let (width, height) = (sane(css_width), sane(css_height));
        self.dpr = if dpr.is_finite() { dpr.max(0.5) } else { 1.0 };
        self.camera.resize(width, height);
        self.target.resize(width, height);
        self.layout.set_aspect(width / height);
        if self.auto_fit {
            self.refit();
            self.camera = self.target;
        }
        self.dirty.positions = true;
    }

    pub(crate) fn set_mode(&mut self, mode: u8) {
        let mode = mode_from_u8(mode);
        if mode == self.mode() {
            return;
        }
        self.layout.set_mode(mode);
        self.auto_fit = true;
        self.dirty = Dirty::ALL;
    }

    pub(crate) fn set_color_mode(&mut self, mode: u8) {
        let mode = ColorMode::from_u8(mode);
        if mode != self.color_mode {
            self.color_mode = mode;
            self.dirty.nodes = true;
        }
    }

    pub(crate) fn set_palette(&mut self, rgba: &[u8]) {
        self.palette.update(rgba);
        self.dirty.nodes = true;
        self.dirty.edges = true;
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    const VALUE: f64 = 1.0e8;

    /// An 800 x 600 scene holding a chain of `n` nodes.
    pub(crate) fn chain(n: u32) -> Scene {
        let mut scene = Scene::new();
        scene.resize(800.0, 600.0, 1.0);
        let count = n as usize;
        let near: Vec<u32> = (0..n)
            .map(|i| if i == 0 { NONE_ID } else { i - 1 })
            .collect();
        scene.add_nodes(&vec![0; count], &vec![0; count], &vec![VALUE; count], &near);
        let src: Vec<u32> = (0..n - 1).collect();
        let dst: Vec<u32> = (1..n).collect();
        scene.add_edges(&src, &dst, &vec![VALUE; count - 1], &vec![0; count - 1]);
        scene
    }

    pub(crate) fn settle(scene: &mut Scene) -> usize {
        let mut frames = 0;
        while scene.advance(0.0) {
            frames += 1;
            assert!(frames < 5_000, "scene never came to rest");
        }
        frames
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{chain, settle};
    use super::*;

    #[test]
    fn add_nodes_assigns_dense_ids_and_counts() {
        let scene = chain(10);
        assert_eq!((scene.node_count(), scene.edge_count()), (10, 9));
        assert_eq!(scene.layout.positions_xy().len(), 20);
    }

    #[test]
    fn add_edges_skips_self_loops_and_unknown_endpoints() {
        let mut scene = chain(3);
        scene.add_edges(&[1, 0, 2], &[1, 99, 0], &[1.0; 3], &[0, 0, 1]);
        assert_eq!(scene.edge_count(), 3);
    }

    #[test]
    fn add_nodes_with_unknown_near_falls_back_to_spiral() {
        let mut scene = Scene::new();
        scene.add_nodes(&[0, 0], &[0, 0], &[1.0, 1.0], &[500, NONE_ID]);
        assert_eq!(scene.node_count(), 2);
    }

    #[test]
    fn empty_scene_needs_no_frames() {
        assert!(!Scene::new().advance(0.0));
    }

    #[test]
    fn scene_comes_to_rest_and_then_needs_no_frames() {
        let mut scene = chain(20);
        assert!(settle(&mut scene) > 0);
        assert!(!scene.advance(0.0));
        assert_eq!(scene.camera, scene.target);
    }

    #[test]
    fn reduced_motion_snaps_the_camera() {
        let mut scene = chain(5);
        settle(&mut scene);
        scene.reduced_motion = true;
        scene.target.zoom(2.0, 0.0, 0.0);
        assert!(!scene.advance(0.0));
        assert_eq!(scene.camera, scene.target);
    }

    #[test]
    fn changing_mode_refits_and_reheats() {
        let mut scene = chain(8);
        settle(&mut scene);
        scene.auto_fit = false;
        scene.set_mode(2);
        assert_eq!(scene.mode(), Mode::Bubble);
        assert!(scene.auto_fit && scene.dirty.nodes && scene.is_hot());
        settle(&mut scene);
        scene.set_mode(2);
        assert!(!scene.is_hot());
        scene.set_mode(1);
        assert_eq!(scene.mode(), Mode::Flow);
    }

    #[test]
    fn regrouping_bubbles_reheats_them() {
        let mut scene = chain(6);
        scene.set_mode(2);
        settle(&mut scene);
        scene.update_nodes(&[1, 77], &[0, 0], &[0.5, 0.5], &[3, 3]);
        assert!(scene.is_hot());
        assert_eq!(scene.nodes[1].cluster, 3);
    }

    #[test]
    fn resize_sanitises_non_finite_sizes() {
        let mut scene = Scene::new();
        scene.resize(f32::NAN, -3.0, f32::INFINITY);
        assert!(scene.camera.width >= 1.0 && scene.camera.height >= 1.0);
        assert!(scene.dpr().is_finite());
    }

    #[test]
    fn late_frames_make_up_steps_within_a_limit() {
        assert_eq!(steps_for(100, 0.0), steps_per_frame(100));
        assert_eq!(steps_for(100, 3.0 * FRAME_MS), 3 * steps_per_frame(100));
        assert_eq!(steps_for(100, 10_000.0), 8 * steps_per_frame(100));
        assert_eq!(steps_for(5_000, 10_000.0), 2 * steps_per_frame(5_000));
        assert_eq!(steps_for(100, f32::NAN), steps_per_frame(100));
    }

    #[test]
    fn steps_per_frame_shrinks_with_graph_size() {
        assert!(steps_per_frame(100) > steps_per_frame(2_000));
        assert!(steps_per_frame(2_000) > steps_per_frame(5_000));
    }

    #[test]
    fn color_mode_from_u8_defaults_to_kind() {
        assert_eq!(ColorMode::from_u8(1), ColorMode::Taint);
        assert_eq!(ColorMode::from_u8(2), ColorMode::Cluster);
        assert_eq!(ColorMode::from_u8(200), ColorMode::Kind);
    }
}
