//! Browser graph view: force, flow and bubble layouts (`abyss-layout`) plus a WebGL2 renderer on
//! an `OffscreenCanvas`, driven from a Web Worker. Node positions never leave wasm memory; the
//! renderer uploads them straight into a GPU texture.

mod camera;
mod gl;
mod grow;
mod interact;
mod pack;
mod pass;
mod scene;
mod shaders;
mod style;

use gl::Renderer;
use scene::{Dirty, Scene};
use wasm_bindgen::prelude::*;
use web_sys::OffscreenCanvas;

/// Owns the layout, the camera and the GL state of one graph canvas.
#[wasm_bindgen]
pub struct GraphView {
    scene: Scene,
    renderer: Renderer,
}

#[wasm_bindgen]
impl GraphView {
    /// Creates the WebGL2 context on `canvas`.
    #[wasm_bindgen(constructor)]
    pub fn new(canvas: OffscreenCanvas) -> Result<GraphView, JsValue> {
        console_error_panic_hook::set_once();
        Ok(GraphView {
            scene: Scene::new(),
            renderer: Renderer::new(canvas)?,
        })
    }

    /// Rebuilds the GL objects after a lost context was restored.
    pub fn restore(&mut self) -> Result<(), JsValue> {
        self.renderer = Renderer::new(self.renderer.canvas())?;
        self.scene.dirty = Dirty::ALL;
        Ok(())
    }

    /// Appends nodes with ids `node_count()..`. Kinds: 0 tx, 1 utxo, 2 address, 3 entity.
    /// Flags: bit i = NodeFlag i in API order. Values set the size. `near`: neighbour id or
    /// `u32::MAX`.
    pub fn add_nodes(&mut self, kinds: &[u8], flags: &[u32], values: &[f64], near: &[u32]) {
        self.scene.add_nodes(kinds, flags, values, near);
    }

    /// Re-sent nodes: new flags, taint (NaN = none), cluster / group (`u32::MAX` = none).
    pub fn update_nodes(&mut self, ids: &[u32], flags: &[u32], taint: &[f32], cluster: &[u32]) {
        self.scene.update_nodes(ids, flags, taint, cluster);
    }

    /// Per-node colours as RGBA quadruples; alpha 0 = back to the colour mode.
    pub fn set_node_colors(&mut self, ids: &[u32], rgba: &[u8]) {
        self.scene.set_node_colors(ids, rgba);
    }

    /// Bubble-map sides: 0 none, 1 before (left / top), 2 after, 3 beside, 4 centre.
    pub fn set_sides(&mut self, ids: &[u32], sides: &[u8]) {
        self.scene.set_sides(ids, sides);
    }

    /// Theme colours as RGBA quadruples in palette slot order.
    pub fn set_palette(&mut self, rgba: &[u8]) {
        self.scene.set_palette(rgba);
    }

    /// Camera moves jump instead of easing when `on`.
    pub fn set_reduced_motion(&mut self, on: bool) {
        self.scene.reduced_motion = on;
    }

    /// Appends edges between known nodes; invalid ones are skipped.
    pub fn add_edges(&mut self, src: &[u32], dst: &[u32], values: &[f64], change: &[u8]) {
        self.scene.add_edges(src, dst, values, change);
    }

    /// Keeps the nodes in place from now on: later data grows into the map.
    pub fn hold(&mut self) {
        self.scene.hold();
    }

    /// New values (sats) for known nodes.
    pub fn set_values(&mut self, ids: &[u32], values: &[f64]) {
        self.scene.set_values(ids, values);
    }

    /// Drops every link, before the current set is added again.
    pub fn clear_edges(&mut self) {
        self.scene.clear_edges();
    }

    /// Resizes the canvas to `css * dpr` device pixels.
    pub fn resize(&mut self, css_width: f32, css_height: f32, dpr: f32) {
        self.scene.resize(css_width, css_height, dpr);
        self.renderer
            .resize(css_width, css_height, self.scene.dpr());
    }

    /// Steps the layout while it is hot, then draws. Returns true while more frames are needed.
    /// `elapsed_ms`: time since the previous frame (0 for the first after a rest).
    pub fn frame(&mut self, elapsed_ms: f32) -> Result<bool, JsValue> {
        let more = self.scene.advance(elapsed_ms);
        self.draw()?;
        Ok(more)
    }

    /// Draws the current state without advancing it (used before reading the canvas back).
    pub fn draw(&mut self) -> Result<(), JsValue> {
        self.scene.pack();
        self.renderer.draw(&mut self.scene)
    }

    /// 0 = organic, 1 = flow, 2 = bubble.
    pub fn set_mode(&mut self, mode: u8) {
        self.scene.set_mode(mode);
    }

    /// Pans the camera by a CSS-pixel delta.
    pub fn pan(&mut self, dx_css: f32, dy_css: f32) {
        self.scene.pan(dx_css, dy_css);
    }

    /// Zooms by `factor`, keeping the CSS-pixel point `(cx, cy)` fixed.
    pub fn zoom(&mut self, factor: f32, cx_css: f32, cy_css: f32) {
        self.scene.zoom(factor, cx_css, cy_css);
    }

    /// Fits the whole graph and follows it while the layout moves.
    pub fn fit(&mut self) {
        self.scene.fit();
    }

    /// Keeps the fitted graph clear of a legend or status bar `px` CSS pixels high.
    pub fn set_inset(&mut self, px: f32) {
        self.scene.set_inset(px);
    }

    /// Brings a node to the middle of the stage.
    pub fn centre_on(&mut self, id: u32) {
        self.scene.centre_on(id);
    }

    /// Node id under the CSS-pixel point, or -1.
    pub fn pick(&self, x_css: f32, y_css: f32) -> i32 {
        self.scene.pick(x_css, y_css)
    }

    /// Highlights a node with its neighbours and dims the rest (-1 = none).
    pub fn set_highlight(&mut self, id: i32) {
        self.scene.set_highlight(id);
    }

    /// Marks the selected node with a ring (-1 = none).
    pub fn set_selected(&mut self, id: i32) {
        self.scene.set_selected(id);
    }

    /// Starts dragging (and pins) a node; false for an unknown id.
    pub fn drag_start(&mut self, id: i32) -> bool {
        self.scene.drag_start(id)
    }

    /// Moves the dragged node to the CSS-pixel point.
    pub fn drag_to(&mut self, x_css: f32, y_css: f32) {
        self.scene.drag_to(x_css, y_css);
    }

    /// Ends the drag; the node stays pinned.
    pub fn drag_end(&mut self) {
        self.scene.drag_end();
    }

    /// Releases a pinned node; false when it was not pinned.
    pub fn unpin(&mut self, id: i32) -> bool {
        self.scene.unpin(id)
    }

    /// 0 = kind/flags, 1 = taint, 2 = cluster.
    pub fn set_color_mode(&mut self, mode: u8) {
        self.scene.set_color_mode(mode);
    }

    /// `[id, x, y, radius, lit]` of up to `max` nodes worth labelling, most important first.
    pub fn label_candidates(&self, max: usize) -> Vec<f32> {
        self.scene.label_candidates(max)
    }

    /// `[x, y]` in CSS pixels of a node, empty when unknown.
    pub fn node_screen_xy(&self, id: u32) -> Vec<f32> {
        self.scene
            .node_screen_xy(id)
            .map(|(x, y)| vec![x, y, self.scene.screen_radius(id as usize)])
            .unwrap_or_default()
    }

    /// Current layout temperature (settled at the configured minimum).
    pub fn alpha(&self) -> f32 {
        self.scene.alpha()
    }

    /// Number of nodes.
    pub fn node_count(&self) -> u32 {
        self.scene.node_count()
    }

    /// Number of edges.
    pub fn edge_count(&self) -> u32 {
        self.scene.edge_count()
    }
}
