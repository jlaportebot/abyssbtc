//! WebGL2 renderer: instanced draws for edges, arrowheads and nodes, with positions fed from an
//! RG32F texture that is filled straight from the layout's wasm memory.

use crate::camera::node_scale;
use crate::pass::{upload, Pass, Primitive};
use crate::scene::Scene;
use crate::shaders::{ARROW_VS, EDGE_FS, EDGE_SEGMENTS, EDGE_VS, NODE_FS, NODE_VS, TEX_WIDTH};
use crate::style::slot;
use abyss_layout::Mode;
use js_sys::{Float32Array, Object, Reflect};
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{OffscreenCanvas, WebGl2RenderingContext as Gl, WebGlTexture};

const INITIAL_TEX_ROWS: u32 = 4;
const FLOATS_PER_TEXEL: usize = 2;
const NODE_VERTICES: i32 = 4;
const ARROW_VERTICES: i32 = 3;
/// How much of its colour a bubble's interior takes; the ring carries the full colour.
const BUBBLE_FILL: f32 = 0.34;
/// Values of the `u_pass` uniform.
const PASS_ALL: i32 = 0;
const PASS_BELOW: i32 = 1;
const PASS_ABOVE: i32 = 2;

/// WebGL2 state for one canvas.
pub(crate) struct Renderer {
    gl: Gl,
    canvas: OffscreenCanvas,
    edges: Pass,
    arrows: Pass,
    nodes: Pass,
    pos_tex: WebGlTexture,
    tex_rows: u32,
}

fn context(canvas: &OffscreenCanvas) -> Result<Gl, JsValue> {
    let options = Object::new();
    Reflect::set(&options, &"antialias".into(), &false.into())?;
    Reflect::set(
        &options,
        &"powerPreference".into(),
        &"high-performance".into(),
    )?;
    let context = canvas
        .get_context_with_context_options("webgl2", &options)?
        .ok_or_else(|| JsValue::from_str("WebGL2 is not available"))?;
    Ok(context.dyn_into::<Gl>()?)
}

fn position_texture(gl: &Gl) -> Result<WebGlTexture, JsValue> {
    let tex = gl
        .create_texture()
        .ok_or_else(|| JsValue::from_str("create_texture failed"))?;
    gl.bind_texture(Gl::TEXTURE_2D, Some(&tex));
    gl.tex_parameteri(Gl::TEXTURE_2D, Gl::TEXTURE_MIN_FILTER, Gl::NEAREST as i32);
    gl.tex_parameteri(Gl::TEXTURE_2D, Gl::TEXTURE_MAG_FILTER, Gl::NEAREST as i32);
    gl.tex_parameteri(Gl::TEXTURE_2D, Gl::TEXTURE_WRAP_S, Gl::CLAMP_TO_EDGE as i32);
    gl.tex_parameteri(Gl::TEXTURE_2D, Gl::TEXTURE_WRAP_T, Gl::CLAMP_TO_EDGE as i32);
    Ok(tex)
}

impl Renderer {
    /// Creates the context, programs and buffers on `canvas`.
    pub(crate) fn new(canvas: OffscreenCanvas) -> Result<Self, JsValue> {
        let gl = context(&canvas)?;
        let edges = Pass::edges(&gl, EDGE_VS, EDGE_FS)?;
        let arrows = Pass::arrows(&gl, ARROW_VS, EDGE_FS, &edges)?;
        let nodes = Pass::nodes(&gl, NODE_VS, NODE_FS)?;
        let pos_tex = position_texture(&gl)?;
        gl.enable(Gl::BLEND);
        gl.blend_func(Gl::ONE, Gl::ONE_MINUS_SRC_ALPHA);
        let mut renderer = Self {
            gl,
            canvas,
            edges,
            arrows,
            nodes,
            pos_tex,
            tex_rows: 0,
        };
        renderer.grow_texture(INITIAL_TEX_ROWS)?;
        Ok(renderer)
    }

    /// The canvas, to build a fresh renderer on after the context was lost.
    pub(crate) fn canvas(&self) -> OffscreenCanvas {
        self.canvas.clone()
    }

    /// Resizes the drawing buffer to `css * dpr` pixels.
    pub(crate) fn resize(&self, css_width: f32, css_height: f32, dpr: f32) {
        self.canvas
            .set_width((css_width * dpr).round().max(1.0) as u32);
        self.canvas
            .set_height((css_height * dpr).round().max(1.0) as u32);
    }

    fn grow_texture(&mut self, rows: u32) -> Result<(), JsValue> {
        self.gl.bind_texture(Gl::TEXTURE_2D, Some(&self.pos_tex));
        self.gl
            .tex_image_2d_with_i32_and_i32_and_i32_and_format_and_type_and_opt_array_buffer_view(
                Gl::TEXTURE_2D,
                0,
                Gl::RG32F as i32,
                TEX_WIDTH as i32,
                rows as i32,
                0,
                Gl::RG,
                Gl::FLOAT,
                None,
            )?;
        self.tex_rows = rows;
        Ok(())
    }

    /// Draws one frame, uploading whatever the scene marked dirty.
    pub(crate) fn draw(&mut self, scene: &mut Scene) -> Result<(), JsValue> {
        self.upload_positions(scene)?;
        if scene.dirty.nodes {
            upload(&self.gl, &mut self.nodes, &scene.node_bytes);
        }
        if scene.dirty.edges {
            upload(&self.gl, &mut self.edges, &scene.edge_bytes);
        }
        scene.dirty = Default::default();
        let cam = scene.camera;
        let pixels = |v: f32| (v * scene.dpr()).round().max(1.0) as i32;
        self.gl
            .viewport(0, 0, pixels(cam.width), pixels(cam.height));
        self.gl.clear_color(0.0, 0.0, 0.0, 0.0);
        self.gl.clear(Gl::COLOR_BUFFER_BIT);
        self.gl.active_texture(Gl::TEXTURE0);
        self.gl.bind_texture(Gl::TEXTURE_2D, Some(&self.pos_tex));
        if scene.focus() < 0 {
            self.draw_links(scene, PASS_ALL);
            self.draw_nodes(scene, PASS_ALL);
            return Ok(());
        }
        // Dimmed links and discs first, then the focused links, then the discs they join.
        for layer in [PASS_BELOW, PASS_ABOVE] {
            self.draw_links(scene, layer);
            self.draw_nodes(scene, layer);
        }
        Ok(())
    }

    fn draw_links(&self, scene: &Scene, layer: i32) {
        let edges = scene.edge_count();
        let strip = Primitive::strip((EDGE_SEGMENTS + 1) * 2);
        self.draw_pass(&self.edges, strip, edges, scene, layer);
        let head = Primitive::triangles(ARROW_VERTICES);
        self.draw_pass(&self.arrows, head, edges, scene, layer);
    }

    fn draw_nodes(&self, scene: &Scene, layer: i32) {
        let strip = Primitive::strip(NODE_VERTICES);
        self.draw_pass(&self.nodes, strip, scene.node_count(), scene, layer);
    }

    fn draw_pass(&self, pass: &Pass, primitive: Primitive, count: u32, scene: &Scene, layer: i32) {
        if count == 0 {
            return;
        }
        self.gl.use_program(Some(&pass.program));
        self.gl.bind_vertex_array(Some(&pass.vao));
        self.gl.uniform1i(pass.uniforms.get("u_pass"), layer);
        self.set_view(pass, scene);
        self.set_style(pass, scene);
        self.gl
            .draw_arrays_instanced(primitive.mode, 0, primitive.vertices, count as i32);
    }

    fn set_view(&self, pass: &Pass, scene: &Scene) {
        let (gl, u, cam) = (&self.gl, &pass.uniforms, scene.camera);
        let zoom = if scene.mode() == Mode::Bubble {
            cam.scale
        } else {
            node_scale(cam.scale)
        };
        gl.uniform1i(u.get("u_pos"), 0);
        gl.uniform2f(u.get("u_res"), cam.width, cam.height);
        gl.uniform3f(u.get("u_view"), cam.scale, cam.offset_x, cam.offset_y);
        gl.uniform1f(u.get("u_nscale"), zoom);
        gl.uniform1f(u.get("u_px"), 1.0 / scene.dpr());
    }

    fn set_style(&self, pass: &Pass, scene: &Scene) {
        let (gl, u) = (&self.gl, &pass.uniforms);
        let colour = |name: &str, index: usize| {
            let [r, g, b, a] = scene.palette.unit(index);
            gl.uniform4f(u.get(name), r, g, b, a);
        };
        let (curve, fill) = match scene.mode() {
            Mode::Organic => (0, 1.0),
            Mode::Flow => (1, 1.0),
            Mode::Bubble => (2, BUBBLE_FILL),
        };
        gl.uniform1i(u.get("u_hi"), scene.focus());
        gl.uniform1i(u.get("u_sel"), scene.selected);
        gl.uniform1i(u.get("u_curve"), curve);
        gl.uniform1i(u.get("u_directed"), i32::from(scene.directed()));
        gl.uniform1f(u.get("u_fill"), fill);
        colour("u_bg", slot::BACKGROUND);
        colour("u_ink", slot::INK);
        colour("u_source", slot::SOURCE_RING);
        colour("u_frontier", slot::FRONTIER_RING);
    }

    fn upload_positions(&mut self, scene: &Scene) -> Result<(), JsValue> {
        let nodes = scene.node_count();
        if nodes == 0 || !scene.dirty.positions {
            return Ok(());
        }
        let rows_needed = nodes.div_ceil(TEX_WIDTH);
        if rows_needed > self.tex_rows {
            self.grow_texture(rows_needed.next_power_of_two())?;
        }
        self.gl.bind_texture(Gl::TEXTURE_2D, Some(&self.pos_tex));
        let xy = scene.layout.positions_xy();
        let full_rows = (nodes / TEX_WIDTH) as i32;
        let row_floats = TEX_WIDTH as usize * FLOATS_PER_TEXEL;
        let split = full_rows as usize * row_floats;
        if full_rows > 0 {
            self.sub_image(0, TEX_WIDTH as i32, full_rows, &xy[..split])?;
        }
        let tail = (nodes % TEX_WIDTH) as i32;
        if tail > 0 {
            let end = split + tail as usize * FLOATS_PER_TEXEL;
            self.sub_image(full_rows, tail, 1, &xy[split..end])?;
        }
        Ok(())
    }

    fn sub_image(&self, row: i32, width: i32, height: i32, floats: &[f32]) -> Result<(), JsValue> {
        // SAFETY: the view aliases `floats`, which lives in wasm linear memory. It is consumed by
        // the texSubImage2D call below before any further wasm allocation could grow (and thereby
        // detach) the memory buffer, and `floats` is not mutated while the view exists.
        let view = unsafe { Float32Array::view(floats) };
        self.gl
            .tex_sub_image_2d_with_i32_and_i32_and_u32_and_type_and_opt_array_buffer_view(
                Gl::TEXTURE_2D,
                0,
                0,
                row,
                width,
                height,
                Gl::RG,
                Gl::FLOAT,
                Some(&view),
            )
    }
}
