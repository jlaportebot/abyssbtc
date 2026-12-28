//! Pointer and keyboard interaction: picking, highlighting, dragging, camera moves and the
//! choice of which nodes deserve a label.

use crate::camera::node_scale;
use crate::scene::Scene;
use crate::style::{FLAG_HUB, FLAG_PINNED, FLAG_SOURCE};
use abyss_layout::Mode;

const PICK_SLACK_PX: f32 = 4.0;
/// Temperature while a node is dragged: neighbours and bubbles make way.
const DRAG_WARMTH: f32 = 0.12;
const UNPIN_WARMTH: f32 = 0.3;
/// Labels are only offered for nodes at least this far inside the stage.
const LABEL_MARGIN_PX: f32 = 4.0;
/// Room around the outermost node centres when fitting dots, in CSS px at scale 1.
const DOT_MARGIN: f32 = 14.0;

impl Scene {
    /// Screen radius (CSS px) of a node under the current camera.
    pub(crate) fn screen_radius(&self, id: usize) -> f32 {
        let scale = self.camera.scale;
        let zoom = if self.mode() == Mode::Bubble {
            scale
        } else {
            node_scale(scale)
        };
        self.radius_of(id) * zoom
    }

    /// Screen position (CSS px) of a node, `None` for an unknown id.
    pub(crate) fn node_screen_xy(&self, id: u32) -> Option<(f32, f32)> {
        let xy = self.layout.positions_xy();
        let base = id as usize * 2;
        let (x, y) = (*xy.get(base)?, *xy.get(base + 1)?);
        Some(self.camera.world_to_screen(x, y))
    }

    /// Node under the screen point (CSS px), or -1. The disc whose centre is closest relative to
    /// its own size wins, so a small neighbour of a big bubble can still be picked.
    pub(crate) fn pick(&self, x_css: f32, y_css: f32) -> i32 {
        let mut best = (-1, f32::MAX);
        for id in 0..self.node_count() {
            let Some((x, y)) = self.node_screen_xy(id) else {
                continue;
            };
            let radius = self.screen_radius(id as usize);
            if radius <= 0.0 {
                continue;
            }
            let reach = radius + PICK_SLACK_PX;
            let closeness = (x - x_css).hypot(y - y_css) / reach;
            if closeness <= 1.0 && closeness < best.1 {
                best = (id as i32, closeness);
            }
        }
        best.0
    }

    fn known(&self, id: i32) -> i32 {
        if id >= 0 && (id as u32) < self.node_count() {
            id
        } else {
            -1
        }
    }

    /// The node whose links and neighbours stand out: the hovered one, else the selected one.
    pub(crate) fn focus(&self) -> i32 {
        if self.highlight >= 0 {
            self.highlight
        } else {
            self.selected
        }
    }

    pub(crate) fn set_highlight(&mut self, id: i32) {
        let id = self.known(id);
        self.dirty.nodes |= id != self.highlight;
        self.highlight = id;
    }

    pub(crate) fn set_selected(&mut self, id: i32) {
        let id = self.known(id);
        self.dirty.nodes |= id != self.selected;
        self.selected = id;
    }

    /// Starts dragging a node: it is pinned where the pointer takes it.
    pub(crate) fn drag_start(&mut self, id: i32) -> bool {
        let Ok(id) = u32::try_from(self.known(id)) else {
            return false;
        };
        self.dragging = Some(id);
        self.auto_fit = false;
        self.set_pinned(id, true);
        true
    }

    pub(crate) fn drag_to(&mut self, x_css: f32, y_css: f32) {
        let Some(id) = self.dragging else {
            return;
        };
        let (x, y) = self.camera.screen_to_world(x_css, y_css);
        // The dragged id was checked when the drag started.
        let _known = self.layout.set_position(id, x, y);
        self.layout.warm(DRAG_WARMTH);
        self.dirty.positions = true;
    }

    pub(crate) fn drag_end(&mut self) {
        self.dragging = None;
    }

    /// Releases a pinned node; false when it was not pinned.
    pub(crate) fn unpin(&mut self, id: i32) -> bool {
        let Ok(id) = u32::try_from(self.known(id)) else {
            return false;
        };
        if self.nodes[id as usize].flags & FLAG_PINNED == 0 {
            return false;
        }
        self.set_pinned(id, false);
        self.layout.warm(UNPIN_WARMTH);
        true
    }

    fn set_pinned(&mut self, id: u32, pinned: bool) {
        let _known = self.layout.set_pinned(id, pinned);
        let flags = &mut self.nodes[id as usize].flags;
        *flags = if pinned {
            *flags | FLAG_PINNED
        } else {
            *flags & !FLAG_PINNED
        };
        self.dirty.nodes = true;
    }

    /// Pans at once: a dragged canvas must stick to the pointer.
    pub(crate) fn pan(&mut self, dx: f32, dy: f32) {
        self.auto_fit = false;
        self.target.pan(dx, dy);
        self.camera = self.target;
    }

    pub(crate) fn zoom(&mut self, factor: f32, cx: f32, cy: f32) {
        self.auto_fit = false;
        self.target.zoom(factor, cx, cy);
    }

    pub(crate) fn fit(&mut self) {
        self.auto_fit = true;
        self.refit();
    }

    /// Brings a node to the middle of the stage.
    pub(crate) fn centre_on(&mut self, id: u32) {
        let base = id as usize * 2;
        if let Some(&[x, y]) = self.layout.positions_xy().get(base..base + 2) {
            self.auto_fit = false;
            self.target.centre_on(x, y);
        }
    }

    /// World bounds including the discs.
    fn extent(&self) -> Option<[f32; 4]> {
        let [mut min_x, mut min_y, mut max_x, mut max_y] = self.layout.bounds()?;
        if self.mode() != Mode::Bubble {
            return Some([
                min_x - DOT_MARGIN,
                min_y - DOT_MARGIN,
                max_x + DOT_MARGIN,
                max_y + DOT_MARGIN,
            ]);
        }
        for (i, at) in self.layout.positions_xy().chunks_exact(2).enumerate() {
            let r = self.radius_of(i);
            if r <= 0.0 {
                continue;
            }
            (min_x, min_y) = (min_x.min(at[0] - r), min_y.min(at[1] - r));
            (max_x, max_y) = (max_x.max(at[0] + r), max_y.max(at[1] + r));
        }
        Some([min_x, min_y, max_x, max_y])
    }

    /// Keeps fitted graphs above the bottom `px` of the stage.
    pub(crate) fn set_inset(&mut self, px: f32) {
        let px = if px.is_finite() { px.max(0.0) } else { 0.0 };
        self.camera.inset_bottom = px;
        self.target.inset_bottom = px;
        if self.auto_fit {
            self.refit();
        }
    }

    pub(crate) fn refit(&mut self) {
        let bubbles = self.mode() == Mode::Bubble;
        (self.camera.bubbles, self.target.bubbles) = (bubbles, bubbles);
        if let Some(bounds) = self.extent() {
            self.target.fit(bounds);
        }
    }

    /// Order of importance for labels: the focus, its neighbours, source nodes, then the rest.
    fn label_class(&self, id: usize) -> u8 {
        let focus = self.focus();
        let touches = |a: u32, b: u32| focus >= 0 && a == focus as u32 && b == id as u32;
        if id as i32 == focus {
            3
        } else if focus >= 0
            && self
                .edges
                .iter()
                .any(|e| touches(e.src, e.dst) || touches(e.dst, e.src))
        {
            2
        } else {
            u8::from(self.nodes[id].flags & (FLAG_SOURCE | FLAG_HUB) != 0)
        }
    }

    /// `[id, x, y, radius, lit]` (CSS px; `lit` 0 or 1) of up to `max` on-screen nodes, most
    /// important first. With a focus, dots outside its neighbourhood get no label; bubbles keep
    /// theirs, to be drawn dimmed.
    pub(crate) fn label_candidates(&self, max: usize) -> Vec<f32> {
        let (width, height) = (self.camera.width, self.camera.height);
        let inside = |v: f32, size: f32| v >= LABEL_MARGIN_PX && v <= size - LABEL_MARGIN_PX;
        let focused = self.focus() >= 0;
        let bubbles = self.mode() == Mode::Bubble;
        let mut found: Vec<(u8, [f32; 5])> = (0..self.node_count())
            .filter_map(|id| Some((id, self.node_screen_xy(id)?)))
            .filter(|&(_, (x, y))| inside(x, width) && inside(y, height))
            .filter(|&(id, _)| self.radius_of(id as usize) > 0.0)
            .filter_map(|(id, (x, y))| {
                let class = self.label_class(id as usize);
                let lit = !focused || class >= 2;
                let row = [
                    id as f32,
                    x,
                    y,
                    self.screen_radius(id as usize),
                    f32::from(u8::from(lit)),
                ];
                (lit || bubbles).then_some((class, row))
            })
            .collect();
        found.sort_by(|a, b| b.0.cmp(&a.0).then(b.1[3].total_cmp(&a.1[3])));
        found
            .into_iter()
            .take(max)
            .flat_map(|(_, row)| row)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::testing::{chain, settle};

    fn settled(n: u32) -> Scene {
        let mut scene = chain(n);
        settle(&mut scene);
        scene
    }

    #[test]
    fn pick_finds_a_node_at_its_screen_position_and_misses_elsewhere() {
        for mode in 0..3 {
            let mut scene = chain(12);
            scene.set_mode(mode);
            settle(&mut scene);
            let (x, y) = scene.node_screen_xy(5).expect("node");
            assert_eq!(scene.pick(x, y), 5, "mode {mode}");
            assert_eq!(scene.pick(-5000.0, -5000.0), -1);
        }
        assert_eq!(Scene::new().pick(5.0, 5.0), -1);
    }

    #[test]
    fn dragging_pins_the_node_under_the_pointer_until_unpinned() {
        let mut scene = settled(6);
        assert!(!scene.drag_start(99));
        assert!(scene.drag_start(2));
        scene.drag_to(50.0, 60.0);
        scene.drag_end();
        settle(&mut scene);
        let (x, y) = scene.node_screen_xy(2).expect("node");
        assert!((x - 50.0).abs() < 1.0 && (y - 60.0).abs() < 1.0, "{x} {y}");
        assert!(scene.unpin(2));
        assert!(!scene.unpin(2));
        assert!(!scene.unpin(-1));
    }

    #[test]
    fn manual_pan_and_zoom_stop_auto_fit_until_fit() {
        let mut scene = settled(10);
        scene.pan(10.0, 0.0);
        assert_eq!(scene.camera, scene.target);
        scene.zoom(2.0, 10.0, 10.0);
        let zoomed = scene.target.scale;
        settle(&mut scene);
        assert_eq!(scene.camera.scale, zoomed);
        scene.fit();
        assert_ne!(scene.target.scale, zoomed);
    }

    #[test]
    fn centring_puts_the_node_in_the_middle() {
        let mut scene = settled(10);
        scene.centre_on(7);
        settle(&mut scene);
        let (x, y) = scene.node_screen_xy(7).expect("node");
        assert!((x - 400.0).abs() < 1.0 && (y - 300.0).abs() < 1.0);
        scene.centre_on(999);
    }

    #[test]
    fn sided_nodes_gather_on_their_side() {
        let mut scene = chain(3);
        scene.set_mode(2);
        scene.set_sides(&[0, 1, 2, 9], &[4, 1, 2, 3]);
        settle(&mut scene);
        let x = |id| scene.node_screen_xy(id).expect("node").0;
        assert!(x(1) < x(0) && x(0) < x(2));
    }

    #[test]
    fn bubbles_outside_the_focus_keep_a_dimmed_label() {
        let mut scene = chain(6);
        scene.set_mode(2);
        settle(&mut scene);
        scene.set_selected(0);
        let rows = scene.label_candidates(100);
        assert_eq!(rows.len(), 6 * 5);
        assert_eq!(rows.chunks(5).filter(|c| c[4] == 1.0).count(), 2);
    }

    #[test]
    fn highlight_and_selection_reject_unknown_ids() {
        let mut scene = chain(3);
        scene.set_highlight(3);
        scene.set_selected(-4);
        assert_eq!((scene.highlight, scene.selected), (-1, -1));
        scene.set_selected(1);
        assert_eq!(scene.selected, 1);
    }

    #[test]
    fn labels_follow_the_focused_neighbourhood() {
        let mut scene = settled(8);
        assert_eq!(scene.label_candidates(100).len(), 8 * 5);
        assert_eq!(scene.label_candidates(3).len(), 3 * 5);
        scene.set_highlight(4);
        let rows = scene.label_candidates(100);
        assert_eq!((rows[0], rows.len()), (4.0, 3 * 5));
        scene.set_highlight(-1);
        scene.set_selected(2);
        assert_eq!(scene.focus(), 2);
        assert_eq!(scene.label_candidates(100).len(), 3 * 5);
    }
}
