//! GLSL ES 3.00 sources. Positions come from an RG32F texture (`TEX_WIDTH` texels per row).

/// Texels per row of the position texture (a power of two so the shader can shift and mask).
pub(crate) const TEX_WIDTH: u32 = 1024;
/// Straight pieces each curved edge is cut into (matches `SEGMENTS` in the edge shader).
pub(crate) const EDGE_SEGMENTS: i32 = 16;

/// Instanced disc quads: per-instance index, radius, colour and flags.
pub(crate) const NODE_VS: &str = r"#version 300 es
precision highp float;
precision highp int;
layout(location = 0) in uint a_index;
layout(location = 1) in float a_radius;
layout(location = 2) in vec4 a_color;
layout(location = 3) in uint a_flags;
uniform highp sampler2D u_pos;
uniform vec2 u_res;
uniform vec3 u_view;
uniform float u_nscale;
uniform int u_hi;
uniform int u_sel;
uniform int u_pass;
out vec2 v_local;
out vec4 v_color;
flat out uint v_flags;
flat out float v_radius;
flat out float v_hot;
flat out float v_selected;
flat out float v_dim;
const float PAD = 8.0;
void main() {
  vec2 corner = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1)) * 2.0 - 1.0;
  ivec2 tc = ivec2(int(a_index & 1023u), int(a_index >> 10));
  vec2 centre = texelFetch(u_pos, tc, 0).rg * u_view.x + u_view.yz;
  float r = a_radius * u_nscale;
  vec2 local = corner * (r + PAD);
  vec2 p = centre + local;
  gl_Position = vec4(p.x / u_res.x * 2.0 - 1.0, 1.0 - p.y / u_res.y * 2.0, 0.0, 1.0);
  v_local = local;
  v_color = a_color;
  v_flags = a_flags;
  v_radius = r;
  v_hot = int(a_index) == u_hi ? 1.0 : 0.0;
  v_selected = int(a_index) == u_sel ? 1.0 : 0.0;
  bool lit = (a_flags & 65536u) != 0u;
  v_dim = (u_hi >= 0 && !lit) ? 0.18 : 1.0;
  // Focused links go between the dimmed discs (pass 1) and the lit ones (pass 2).
  if ((u_pass == 1 && lit) || (u_pass == 2 && !lit)) { gl_Position = vec4(2.0, 2.0, 2.0, 1.0); }
}
";

/// Anti-aliased disc with a ring. Source nodes get an outer halo ring, frontier nodes are hollow,
/// pinned nodes carry a centre dot, and hover / selection add an ink ring.
pub(crate) const NODE_FS: &str = r"#version 300 es
precision highp float;
precision highp int;
in vec2 v_local;
in vec4 v_color;
flat in uint v_flags;
flat in float v_radius;
flat in float v_hot;
flat in float v_selected;
flat in float v_dim;
uniform float u_fill;
uniform float u_px;
uniform vec4 u_bg;
uniform vec4 u_ink;
uniform vec4 u_source;
uniform vec4 u_frontier;
out vec4 o_color;
float cover(float d) { return clamp(0.5 - d / u_px, 0.0, 1.0); }
vec4 over(vec4 top, vec4 under) { return top + under * (1.0 - top.a); }
vec4 ring(float d, float at, float width, vec3 rgb) {
  float a = cover(abs(d - at) - width * 0.5);
  return vec4(rgb * a, a);
}
void main() {
  float dist = length(v_local);
  float d = dist - v_radius;
  bool frontier = (v_flags & 64u) != 0u;
  bool bubbles = u_fill < 0.99;
  bool hub = (v_flags & 128u) != 0u;
  bool risk = (v_flags & 256u) != 0u;
  bool quiet = (v_flags & 512u) != 0u;
  if (v_radius <= 0.0) discard;
  float fill_mix = frontier ? 0.1 : (quiet ? 0.08 : u_fill + 0.14 * v_hot);
  vec3 fill = mix(u_bg.rgb, v_color.rgb, clamp(fill_mix, 0.0, 1.0));
  if (hub) { fill = mix(u_bg.rgb, u_ink.rgb, 0.08 + 0.05 * v_hot); }
  float body = cover(d);
  vec4 color = vec4(fill * body, body);
  float edge_w = bubbles ? 1.6 : 1.0;
  vec3 edge_rgb = frontier ? u_frontier.rgb : (bubbles ? v_color.rgb : u_bg.rgb);
  if (hub) { edge_w = 2.5; edge_rgb = mix(u_bg.rgb, u_ink.rgb, 0.7); }
  float dash = 1.0;
  if (quiet) { dash = step(fract(atan(v_local.y, v_local.x) * v_radius / 8.0), 0.55); }
  color = over(ring(d, -edge_w * 0.5, edge_w, edge_rgb) * dash, color);
  if (risk) {
    color = over(ring(d, -4.5, 1.5, u_source.rgb), color);
    color = over(ring(d, -0.8, 1.6, u_source.rgb), color);
  }
  if ((v_flags & 1u) != 0u) { color = over(ring(d, 3.0, 2.0, u_source.rgb), color); }
  if ((v_flags & 131072u) != 0u) {
    float dot_a = cover(dist - max(1.5, min(v_radius * 0.3, 3.0)));
    color = over(vec4(u_ink.rgb * dot_a, dot_a), color);
  }
  if (v_selected > 0.5) { color = over(ring(d, 5.0, 2.0, u_ink.rgb), color); }
  else if (v_hot > 0.5) { color = over(ring(d, 1.5, 1.5, u_ink.rgb), color); }
  color *= v_dim;
  if (color.a <= 0.003) discard;
  o_color = color;
}
";

/// Shared by the edge body and the arrowhead: endpoints from the position texture and the curve.
macro_rules! curve_glsl {
    () => {
        r"#version 300 es
precision highp float;
precision highp int;
layout(location = 0) in uvec2 a_ends;
layout(location = 1) in float a_width;
layout(location = 2) in vec4 a_color;
layout(location = 3) in float a_target_radius;
uniform highp sampler2D u_pos;
uniform vec2 u_res;
uniform vec3 u_view;
uniform float u_nscale;
uniform int u_hi;
uniform int u_curve;
uniform int u_pass;
uniform int u_sel;
uniform int u_directed;
uniform vec4 u_ink;
vec2 endpoint(uint index) {
  ivec2 tc = ivec2(int(index & 1023u), int(index >> 10));
  return texelFetch(u_pos, tc, 0).rg * u_view.x + u_view.yz;
}
// Cubic control points: a horizontal S for flows, else a slight arc.
void controls(vec2 p0, vec2 p1, out vec2 c1, out vec2 c2) {
  vec2 d = p1 - p0;
  if (u_curve == 1) {
    float run = max(abs(d.x) * 0.5, 12.0) * (d.x < 0.0 ? -1.0 : 1.0);
    c1 = p0 + vec2(run, 0.0);
    c2 = p1 - vec2(run, 0.0);
  } else {
    vec2 bow = vec2(-d.y, d.x) * (u_curve == 2 ? 0.14 : 0.08);
    c1 = p0 + d / 3.0 + bow;
    c2 = p0 + d * 2.0 / 3.0 + bow;
  }
}
vec4 shade(float along) {
  bool touches = int(a_ends.x) == u_hi || int(a_ends.y) == u_hi;
  vec4 color = vec4(a_color.rgb, a_color.a * mix(0.55, 1.0, along));
  if (a_width < 0.0) { color = a_color; }
  vec3 lit = u_directed == 1 ? a_color.rgb : u_ink.rgb;
  if (u_hi >= 0) { color = touches ? vec4(lit, 0.92) : vec4(color.rgb, color.a * 0.18); }
  return color;
}
bool skipped() {
  bool touches = int(a_ends.x) == u_hi || int(a_ends.y) == u_hi;
  return (u_pass == 1 && touches) || (u_pass == 2 && !touches);
}
vec4 clip(vec2 p) {
  if (skipped()) { return vec4(2.0, 2.0, 2.0, 1.0); }
  return vec4(p.x / u_res.x * 2.0 - 1.0, 1.0 - p.y / u_res.y * 2.0, 0.0, 1.0);
}
"
    };
}

/// Curved edge ribbons, stronger towards the target.
pub(crate) const EDGE_VS: &str = concat!(
    curve_glsl!(),
    r"out float v_across;
out float v_half;
out vec4 v_color;
out float v_dash;
const float AA = 1.0;
const int SEGMENTS = 16;
void main() {
  float t = float(gl_VertexID >> 1) / float(SEGMENTS);
  float side = float(gl_VertexID & 1) * 2.0 - 1.0;
  vec2 p0 = endpoint(a_ends.x), p1 = endpoint(a_ends.y), c1, c2;
  controls(p0, p1, c1, c2);
  float s = 1.0 - t;
  vec2 p = s * s * s * p0 + 3.0 * s * s * t * c1 + 3.0 * s * t * t * c2 + t * t * t * p1;
  vec2 tangent = s * s * (c1 - p0) + 2.0 * s * t * (c2 - c1) + t * t * (p1 - c2);
  float len = length(tangent);
  vec2 dir = len > 1.0e-4 ? tangent / len : vec2(1.0, 0.0);
  bool touches = int(a_ends.x) == u_hi || int(a_ends.y) == u_hi;
  float extra = touches ? (u_directed == 1 ? 0.6 : 1.4) : 0.0;
  float half_w = (abs(a_width) + extra) * 0.5;
  gl_Position = clip(p + vec2(-dir.y, dir.x) * side * (half_w + AA));
  v_across = side * (half_w + AA);
  v_half = half_w;
  v_color = shade(t);
  v_dash = a_width < 0.0 ? t * distance(p0, p1) : -1.0;
}
"
);

/// Arrowheads sitting on the rim of the target node.
pub(crate) const ARROW_VS: &str = concat!(
    curve_glsl!(),
    r"out float v_across;
out float v_half;
out vec4 v_color;
out float v_dash;
void main() {
  vec2 p0 = endpoint(a_ends.x), p1 = endpoint(a_ends.y), c1, c2;
  controls(p0, p1, c1, c2);
  vec2 tangent = p1 - c2;
  float len = length(tangent);
  vec2 dir = len > 1.0e-4 ? tangent / len : vec2(1.0, 0.0);
  // Heads shrink with the nodes, so dense graphs seen from afar do not turn into fur.
  float size = (3.0 + abs(a_width) * 1.2) * clamp(u_nscale * u_nscale, 0.35, 1.3);
  // A selected node wears a ring outside its rim; the head stops before it.
  float gap = int(a_ends.y) == u_sel ? 7.0 : 1.0;
  vec2 tip = p1 - dir * (a_target_radius * u_nscale + gap);
  // Edges too short to hold a head stay plain.
  float fits = distance(p0, p1) > a_target_radius * u_nscale + size * 2.0 ? 1.0 : 0.0;
  if (a_width < 0.0) { fits = 0.0; }
  float side = gl_VertexID == 0 ? 0.0 : (gl_VertexID == 1 ? 1.0 : -1.0);
  vec2 back = gl_VertexID == 0 ? vec2(0.0) : dir * size;
  gl_Position = clip(tip + (vec2(-dir.y, dir.x) * side * size * 0.5 - back) * fits);
  v_across = 0.0;
  v_half = 1.0;
  v_color = shade(1.0);
  v_dash = -1.0;
}
"
);

/// Anti-aliased edge body and arrowhead, premultiplied output.
pub(crate) const EDGE_FS: &str = r"#version 300 es
precision highp float;
in float v_across;
in float v_half;
in vec4 v_color;
in float v_dash;
uniform float u_px;
out vec4 o_color;
void main() {
  if (v_dash >= 0.0 && fract(v_dash / 7.0) > 0.55) discard;
  float cover = clamp((v_half - abs(v_across)) / u_px + 0.5, 0.0, 1.0);
  float a = v_color.a * cover;
  if (a <= 0.003) discard;
  o_color = vec4(v_color.rgb * a, a);
}
";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{
        FLAG_FRONTIER, FLAG_HUB, FLAG_LIT, FLAG_PINNED, FLAG_QUIET, FLAG_RISK, FLAG_SOURCE,
    };

    #[test]
    fn texture_width_matches_shader_mask_and_shift() {
        assert_eq!(TEX_WIDTH, 1024);
        for src in [NODE_VS, EDGE_VS, ARROW_VS] {
            assert!(src.contains("1023u") && src.contains(">> 10"));
        }
    }

    #[test]
    fn shader_flag_literals_match_flag_constants() {
        for bit in [
            FLAG_SOURCE,
            FLAG_FRONTIER,
            FLAG_PINNED,
            FLAG_HUB,
            FLAG_RISK,
            FLAG_QUIET,
        ] {
            assert!(NODE_FS.contains(&format!("& {bit}u")), "{bit}");
        }
        assert!(NODE_VS.contains(&format!("& {FLAG_LIT}u")));
    }

    #[test]
    fn segment_count_matches_the_edge_shader() {
        assert!(EDGE_VS.contains(&format!("SEGMENTS = {EDGE_SEGMENTS};")));
    }

    #[test]
    fn all_sources_declare_version_300_es() {
        for src in [NODE_VS, NODE_FS, EDGE_VS, ARROW_VS, EDGE_FS] {
            assert!(src.starts_with("#version 300 es"));
        }
    }
}
