//! One shader program with its instance buffer and attribute layout.

use crate::style::{EDGE_INSTANCE_BYTES, NODE_INSTANCE_BYTES};
use std::collections::HashMap;
use wasm_bindgen::JsValue;
use web_sys::{
    WebGl2RenderingContext as Gl, WebGlBuffer, WebGlProgram, WebGlShader, WebGlUniformLocation,
    WebGlVertexArrayObject,
};

const UNIFORMS: [&str; 15] = [
    "u_directed",
    "u_pos",
    "u_res",
    "u_view",
    "u_nscale",
    "u_px",
    "u_hi",
    "u_sel",
    "u_pass",
    "u_curve",
    "u_fill",
    "u_bg",
    "u_ink",
    "u_source",
    "u_frontier",
];

/// Uniform locations by name; a program that does not use one simply lacks it.
pub(crate) struct Uniforms(HashMap<&'static str, WebGlUniformLocation>);

impl Uniforms {
    pub(crate) fn get(&self, name: &str) -> Option<&WebGlUniformLocation> {
        self.0.get(name)
    }
}

/// What one instance of a pass is made of.
#[derive(Clone, Copy)]
pub(crate) struct Primitive {
    pub mode: u32,
    pub vertices: i32,
}

impl Primitive {
    pub(crate) fn strip(vertices: i32) -> Self {
        Self {
            mode: Gl::TRIANGLE_STRIP,
            vertices,
        }
    }

    pub(crate) fn triangles(vertices: i32) -> Self {
        Self {
            mode: Gl::TRIANGLES,
            vertices,
        }
    }
}

/// An instanced draw: program, vertex array and instance buffer.
pub(crate) struct Pass {
    pub(crate) program: WebGlProgram,
    pub(crate) vao: WebGlVertexArrayObject,
    buffer: WebGlBuffer,
    capacity: usize,
    pub(crate) uniforms: Uniforms,
}

fn failed(what: &str) -> JsValue {
    JsValue::from_str(&format!("{what} failed"))
}

fn compile(gl: &Gl, kind: u32, source: &str) -> Result<WebGlShader, JsValue> {
    let shader = gl
        .create_shader(kind)
        .ok_or_else(|| failed("create_shader"))?;
    gl.shader_source(&shader, source);
    gl.compile_shader(&shader);
    if gl
        .get_shader_parameter(&shader, Gl::COMPILE_STATUS)
        .as_bool()
        == Some(true)
    {
        return Ok(shader);
    }
    let log = gl.get_shader_info_log(&shader).unwrap_or_default();
    Err(failed(&format!("shader compile ({log})")))
}

fn link(gl: &Gl, vs: &str, fs: &str) -> Result<WebGlProgram, JsValue> {
    let program = gl
        .create_program()
        .ok_or_else(|| failed("create_program"))?;
    gl.attach_shader(&program, &compile(gl, Gl::VERTEX_SHADER, vs)?);
    gl.attach_shader(&program, &compile(gl, Gl::FRAGMENT_SHADER, fs)?);
    gl.link_program(&program);
    if gl
        .get_program_parameter(&program, Gl::LINK_STATUS)
        .as_bool()
        == Some(true)
    {
        return Ok(program);
    }
    let log = gl.get_program_info_log(&program).unwrap_or_default();
    Err(failed(&format!("program link ({log})")))
}

fn instanced(gl: &Gl, count: u32) {
    for index in 0..count {
        gl.enable_vertex_attrib_array(index);
        gl.vertex_attrib_divisor(index, 1);
    }
}

fn node_attributes(gl: &Gl) {
    let stride = NODE_INSTANCE_BYTES as i32;
    gl.vertex_attrib_i_pointer_with_i32(0, 1, Gl::UNSIGNED_INT, stride, 0);
    gl.vertex_attrib_pointer_with_i32(1, 1, Gl::FLOAT, false, stride, 4);
    gl.vertex_attrib_pointer_with_i32(2, 4, Gl::UNSIGNED_BYTE, true, stride, 8);
    gl.vertex_attrib_i_pointer_with_i32(3, 1, Gl::UNSIGNED_INT, stride, 12);
    instanced(gl, 4);
}

fn edge_attributes(gl: &Gl) {
    let stride = EDGE_INSTANCE_BYTES as i32;
    gl.vertex_attrib_i_pointer_with_i32(0, 2, Gl::UNSIGNED_INT, stride, 0);
    gl.vertex_attrib_pointer_with_i32(1, 1, Gl::FLOAT, false, stride, 8);
    gl.vertex_attrib_pointer_with_i32(2, 4, Gl::UNSIGNED_BYTE, true, stride, 12);
    gl.vertex_attrib_pointer_with_i32(3, 1, Gl::FLOAT, false, stride, 16);
    instanced(gl, 4);
}

impl Pass {
    fn build(
        gl: &Gl,
        vs: &str,
        fs: &str,
        buffer: WebGlBuffer,
        attributes: fn(&Gl),
    ) -> Result<Self, JsValue> {
        let program = link(gl, vs, fs)?;
        let vao = gl
            .create_vertex_array()
            .ok_or_else(|| failed("create_vertex_array"))?;
        gl.bind_vertex_array(Some(&vao));
        gl.bind_buffer(Gl::ARRAY_BUFFER, Some(&buffer));
        attributes(gl);
        gl.bind_vertex_array(None);
        let found = UNIFORMS
            .iter()
            .filter_map(|&name| Some((name, gl.get_uniform_location(&program, name)?)))
            .collect();
        Ok(Self {
            program,
            vao,
            buffer,
            capacity: 0,
            uniforms: Uniforms(found),
        })
    }

    pub(crate) fn nodes(gl: &Gl, vs: &str, fs: &str) -> Result<Self, JsValue> {
        let buffer = gl.create_buffer().ok_or_else(|| failed("create_buffer"))?;
        Self::build(gl, vs, fs, buffer, node_attributes)
    }

    pub(crate) fn edges(gl: &Gl, vs: &str, fs: &str) -> Result<Self, JsValue> {
        let buffer = gl.create_buffer().ok_or_else(|| failed("create_buffer"))?;
        Self::build(gl, vs, fs, buffer, edge_attributes)
    }

    /// A second program over the edge instances of `edges`.
    pub(crate) fn arrows(gl: &Gl, vs: &str, fs: &str, edges: &Pass) -> Result<Self, JsValue> {
        Self::build(gl, vs, fs, edges.buffer.clone(), edge_attributes)
    }
}

/// Copies the instances into the pass's buffer, growing it in powers of two.
pub(crate) fn upload(gl: &Gl, pass: &mut Pass, bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    gl.bind_buffer(Gl::ARRAY_BUFFER, Some(&pass.buffer));
    if bytes.len() > pass.capacity {
        let capacity = bytes.len().next_power_of_two();
        gl.buffer_data_with_i32(Gl::ARRAY_BUFFER, capacity as i32, Gl::DYNAMIC_DRAW);
        pass.capacity = capacity;
    }
    gl.buffer_sub_data_with_i32_and_u8_array(Gl::ARRAY_BUFFER, 0, bytes);
}
