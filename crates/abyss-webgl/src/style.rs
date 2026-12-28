//! Theme palette, value -> size mapping, flag bits and GPU instance packing.

/// `NodeFlag` bits in API order (docs/API.md): source, coinbase, coinjoin, exchange_like,
/// change, peel, frontier.
pub(crate) const FLAG_SOURCE: u32 = 1 << 0;
pub(crate) const FLAG_COINBASE: u32 = 1 << 1;
pub(crate) const FLAG_COINJOIN: u32 = 1 << 2;
pub(crate) const FLAG_EXCHANGE_LIKE: u32 = 1 << 3;
// Read by the GLSL fragment shader as a literal (checked by a test in shaders.rs).
#[allow(dead_code)]
pub(crate) const FLAG_FRONTIER: u32 = 1 << 6;
/// The node the whole map is about: a neutral look of its own and a bounded size.
pub(crate) const FLAG_HUB: u32 = 1 << 7;
// Drawn by the fragment shader as literals (checked by a test in shaders.rs).
#[allow(dead_code)]
pub(crate) const FLAG_RISK: u32 = 1 << 8;
#[allow(dead_code)]
pub(crate) const FLAG_QUIET: u32 = 1 << 9;
/// The node left the data: not drawn, not picked, takes no room.
pub(crate) const FLAG_HIDDEN: u32 = 1 << 10;
/// Renderer-only bit: the node is the highlighted one or one of its neighbours.
pub(crate) const FLAG_LIT: u32 = 1 << 16;
/// Renderer-only bit: the node was pinned by dragging it.
pub(crate) const FLAG_PINNED: u32 = 1 << 17;

/// Marker for "no neighbour" / "no cluster" in the u32 wire arrays.
pub(crate) const NONE_ID: u32 = u32::MAX;

/// Bytes per packed node instance: index, radius, rgba8, flags.
pub(crate) const NODE_INSTANCE_BYTES: usize = 16;
/// Bytes per packed edge instance: src, dst, width, rgba8, target radius.
pub(crate) const EDGE_INSTANCE_BYTES: usize = 20;

/// Palette slot indices. The page sends one RGBA quadruple per slot, in this order.
pub(crate) mod slot {
    pub(crate) const TX: usize = 0;
    pub(crate) const UTXO: usize = 1;
    pub(crate) const ADDRESS: usize = 2;
    pub(crate) const ENTITY: usize = 3;
    pub(crate) const COINJOIN: usize = 4;
    pub(crate) const EXCHANGE: usize = 5;
    pub(crate) const COINBASE: usize = 6;
    pub(crate) const NEUTRAL: usize = 7;
    pub(crate) const TAINTED: usize = 8;
    pub(crate) const EDGE: usize = 9;
    pub(crate) const SOURCE_RING: usize = 10;
    pub(crate) const FRONTIER_RING: usize = 11;
    pub(crate) const INK: usize = 12;
    pub(crate) const BACKGROUND: usize = 13;
    pub(crate) const GROUP_FIRST: usize = 14;
    pub(crate) const IN: usize = 17;
    pub(crate) const OUT: usize = 18;
    pub(crate) const COUNT: usize = 19;
}

/// Colour groups with a hue of their own; the rest share the neutral colour.
pub(crate) const GROUP_HUES: usize = slot::IN - slot::GROUP_FIRST;

/// Dot radius range (CSS px) of the organic and flow modes.
const DOT_RADIUS_PX: (f32, f32) = (3.5, 14.0);
/// Bubble radius range (world units) of the bubble mode.
const BUBBLE_RADIUS: (f32, f32) = (7.0, 46.0);
/// The hub is at most this much wider than the largest other bubble.
const HUB_RADIUS_LIMIT: f32 = 1.3;
/// Width range of the links of a directed map, by their value.
const FLOW_WIDTH_PX: (f32, f32) = (1.0, 2.8);
/// Co-spend links: a thin line; the negative width tells the shader to dash it.
pub(crate) const DASHED_WIDTH_PX: f32 = -1.2;
const MIN_EDGE_WIDTH_PX: f32 = 0.8;
const MAX_EDGE_WIDTH_PX: f32 = 3.5;
const EDGE_WIDTH_PER_DECADE: f32 = 0.4;
const SATS_UNIT: f64 = 1_000.0;
const MASS_PER_DECADE: f32 = 0.16;
/// Change outputs are drawn at this share of the edge colour's opacity.
const CHANGE_ALPHA: f32 = 0.5;

/// Colours of the page theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Palette([[u8; 4]; slot::COUNT]);

impl Default for Palette {
    /// The dark theme.
    fn default() -> Self {
        Self([
            [51, 140, 237, 255],
            [0, 168, 136, 255],
            [0, 168, 136, 255],
            [231, 102, 36, 255],
            [152, 135, 239, 255],
            [231, 102, 36, 255],
            [210, 142, 5, 255],
            [120, 132, 148, 255],
            [235, 98, 99, 255],
            [130, 146, 166, 130],
            [242, 194, 56, 255],
            [134, 147, 162, 255],
            [236, 240, 245, 255],
            [17, 21, 26, 255],
            [51, 140, 237, 255],
            [231, 102, 36, 255],
            [0, 168, 136, 255],
            [63, 185, 134, 255],
            [229, 100, 102, 255],
        ])
    }
}

impl Palette {
    /// Overrides the leading slots with `rgba` quadruples; missing or extra bytes are ignored.
    pub(crate) fn update(&mut self, rgba: &[u8]) {
        for (colour, bytes) in self.0.iter_mut().zip(rgba.chunks_exact(4)) {
            colour.copy_from_slice(bytes);
        }
    }

    pub(crate) fn get(&self, index: usize) -> [u8; 4] {
        self.0[index.min(slot::COUNT - 1)]
    }

    /// A slot as linear 0..1 floats for a shader uniform.
    pub(crate) fn unit(&self, index: usize) -> [f32; 4] {
        self.get(index).map(|c| f32::from(c) / 255.0)
    }

    /// Fill colour by kind, special flags first.
    pub(crate) fn kind(&self, kind: u8, flags: u32) -> [u8; 4] {
        let special = [
            (FLAG_COINJOIN, slot::COINJOIN),
            (FLAG_EXCHANGE_LIKE, slot::EXCHANGE),
            (FLAG_COINBASE, slot::COINBASE),
        ];
        if let Some(&(_, index)) = special.iter().find(|(bit, _)| flags & bit != 0) {
            return self.get(index);
        }
        self.get(match kind {
            1 => slot::UTXO,
            2 => slot::ADDRESS,
            3 => slot::ENTITY,
            _ => slot::TX,
        })
    }

    /// Neutral to tainted by the taint share; NaN (unknown) stays neutral.
    pub(crate) fn taint(&self, share: f32) -> [u8; 4] {
        let neutral = self.get(slot::NEUTRAL);
        if share.is_nan() {
            return neutral;
        }
        let t = share.clamp(0.0, 1.0);
        let tainted = self.get(slot::TAINTED);
        let mut out = neutral;
        for (o, b) in out.iter_mut().zip(tainted) {
            *o = (f32::from(*o) + (f32::from(b) - f32::from(*o)) * t).round() as u8;
        }
        out
    }

    /// Hue of the group ranked `rank` by size; later groups fold into neutral.
    pub(crate) fn group(&self, rank: Option<usize>) -> [u8; 4] {
        match rank {
            Some(rank) if rank < GROUP_HUES => self.get(slot::GROUP_FIRST + rank),
            _ => self.get(slot::NEUTRAL),
        }
    }

    pub(crate) fn edge(&self, is_change: bool) -> [u8; 4] {
        let mut colour = self.get(slot::EDGE);
        if is_change {
            colour[3] = (f32::from(colour[3]) * CHANGE_ALPHA).round() as u8;
        }
        colour
    }
}

/// Share of the radius range a value takes: proportional to its square root, so disc area
/// follows value.
fn area_share(value: f64, largest: f64) -> f32 {
    if value.is_nan() || value <= 0.0 || largest <= 0.0 {
        return 0.0;
    }
    (value / largest).min(1.0).sqrt() as f32
}

/// Dot radius in CSS pixels (organic and flow modes).
pub(crate) fn dot_radius(value: f64, largest: f64) -> f32 {
    DOT_RADIUS_PX.0 + (DOT_RADIUS_PX.1 - DOT_RADIUS_PX.0) * area_share(value, largest)
}

/// Bubble radius in world units (bubble mode).
pub(crate) fn bubble_radius(value: f64, largest: f64) -> f32 {
    BUBBLE_RADIUS.0 + (BUBBLE_RADIUS.1 - BUBBLE_RADIUS.0) * area_share(value, largest)
}

/// Radius of the hub: like any bubble, but never far beyond the largest other one.
pub(crate) fn hub_radius(value: f64, largest_other: f64) -> f32 {
    if largest_other <= 0.0 || value <= largest_other {
        return bubble_radius(value, largest_other.max(value));
    }
    BUBBLE_RADIUS.1 * ((value / largest_other).sqrt() as f32).min(HUB_RADIUS_LIMIT)
}

/// Width of a link of a directed map, proportional to the root of its share.
pub(crate) fn flow_width(value_sats: f64, largest: f64) -> f32 {
    FLOW_WIDTH_PX.0 + (FLOW_WIDTH_PX.1 - FLOW_WIDTH_PX.0) * area_share(value_sats, largest)
}

fn decades(value_sats: f64) -> f32 {
    (1.0 + value_sats.max(0.0) / SATS_UNIT).log10() as f32
}

/// Layout mass: bigger values repel a little more.
pub(crate) fn node_mass(value_sats: f64) -> f32 {
    1.0 + MASS_PER_DECADE * decades(value_sats).min(12.0)
}

/// Edge width in CSS pixels, logarithmic in the value (sats).
pub(crate) fn edge_width(value_sats: f64) -> f32 {
    (MIN_EDGE_WIDTH_PX + EDGE_WIDTH_PER_DECADE * decades(value_sats))
        .clamp(MIN_EDGE_WIDTH_PX, MAX_EDGE_WIDTH_PX)
}

/// Appends one node instance (16 bytes, little endian) to `out`.
pub(crate) fn pack_node(out: &mut Vec<u8>, index: u32, radius: f32, rgba: [u8; 4], flags: u32) {
    out.extend_from_slice(&index.to_le_bytes());
    out.extend_from_slice(&radius.to_le_bytes());
    out.extend_from_slice(&rgba);
    out.extend_from_slice(&flags.to_le_bytes());
}

/// One edge as the vertex shader reads it.
pub(crate) struct EdgeInstance {
    pub src: u32,
    pub dst: u32,
    pub width: f32,
    pub rgba: [u8; 4],
    /// Radius of the target node, where the arrowhead ends.
    pub target_radius: f32,
}

impl EdgeInstance {
    /// Appends the instance (20 bytes, little endian) to `out`.
    pub(crate) fn pack(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.src.to_le_bytes());
        out.extend_from_slice(&self.dst.to_le_bytes());
        out.extend_from_slice(&self.width.to_le_bytes());
        out.extend_from_slice(&self.rgba);
        out.extend_from_slice(&self.target_radius.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disc_area_follows_value_and_is_clamped() {
        assert_eq!(dot_radius(0.0, 100.0), DOT_RADIUS_PX.0);
        assert_eq!(dot_radius(100.0, 100.0), DOT_RADIUS_PX.1);
        assert_eq!(dot_radius(1.0e9, 100.0), DOT_RADIUS_PX.1);
        assert_eq!(dot_radius(f64::NAN, 100.0), DOT_RADIUS_PX.0);
        assert_eq!(dot_radius(5.0, 0.0), DOT_RADIUS_PX.0);
        let quarter = bubble_radius(25.0, 100.0);
        assert!((quarter - (BUBBLE_RADIUS.0 + BUBBLE_RADIUS.1) * 0.5).abs() < 1e-4);
    }

    #[test]
    fn the_hub_stays_close_to_the_largest_other_bubble() {
        assert_eq!(
            hub_radius(1.0e12, 100.0),
            BUBBLE_RADIUS.1 * HUB_RADIUS_LIMIT
        );
        assert_eq!(hub_radius(50.0, 100.0), bubble_radius(50.0, 100.0));
        assert_eq!(hub_radius(50.0, 0.0), BUBBLE_RADIUS.1);
        assert!(flow_width(100.0, 100.0) > flow_width(1.0, 100.0));
    }

    #[test]
    fn edge_width_grows_with_value_and_is_clamped() {
        assert_eq!(edge_width(0.0), MIN_EDGE_WIDTH_PX);
        assert!(edge_width(1.0e7) > edge_width(1.0e4));
        assert_eq!(edge_width(1.0e300), MAX_EDGE_WIDTH_PX);
        assert!(node_mass(1.0e10) > node_mass(1.0e4));
        assert_eq!(node_mass(-1.0), 1.0);
    }

    #[test]
    fn palette_takes_whole_quadruples_from_the_page() {
        let mut palette = Palette::default();
        let before = palette.get(slot::UTXO);
        palette.update(&[1, 2, 3, 4, 9, 9]);
        assert_eq!(palette.get(slot::TX), [1, 2, 3, 4]);
        assert_eq!(palette.get(slot::UTXO), before);
        assert_eq!(palette.unit(slot::TX)[3], 4.0 / 255.0);
        assert_eq!(palette.get(999), palette.get(slot::COUNT - 1));
    }

    #[test]
    fn special_flags_win_over_kind() {
        let palette = Palette::default();
        assert_eq!(palette.kind(0, 0), palette.get(slot::TX));
        assert_eq!(palette.kind(0, FLAG_COINJOIN), palette.get(slot::COINJOIN));
        assert_eq!(palette.kind(1, 0), palette.get(slot::UTXO));
        assert_eq!(palette.kind(1, FLAG_COINBASE), palette.get(slot::COINBASE));
    }

    #[test]
    fn taint_interpolates_and_small_groups_fold_into_neutral() {
        let palette = Palette::default();
        assert_eq!(palette.taint(f32::NAN), palette.get(slot::NEUTRAL));
        assert_eq!(palette.taint(7.0), palette.get(slot::TAINTED));
        assert_eq!(palette.group(Some(0)), palette.get(slot::GROUP_FIRST));
        assert_eq!(palette.group(Some(GROUP_HUES)), palette.get(slot::NEUTRAL));
        assert_eq!(palette.group(None), palette.get(slot::NEUTRAL));
        assert!(palette.edge(true)[3] < palette.edge(false)[3]);
    }

    #[test]
    fn instances_pack_little_endian_fields() {
        let mut out = Vec::new();
        pack_node(&mut out, 7, 2.5, [1, 2, 3, 4], 0x0102_0304);
        assert_eq!(out.len(), NODE_INSTANCE_BYTES);
        assert_eq!(&out[..4], &7u32.to_le_bytes());
        assert_eq!(&out[8..12], &[1, 2, 3, 4]);
        out.clear();
        let edge = EdgeInstance {
            src: 3,
            dst: 9,
            width: 1.25,
            rgba: [9, 8, 7, 6],
            target_radius: 4.0,
        };
        edge.pack(&mut out);
        assert_eq!(out.len(), EDGE_INSTANCE_BYTES);
        assert_eq!(&out[4..8], &9u32.to_le_bytes());
        assert_eq!(&out[16..], &4.0f32.to_le_bytes());
    }
}
