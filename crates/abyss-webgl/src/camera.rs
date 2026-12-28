//! Pure world <-> screen math (CSS pixels). No GL, fully unit-testable.

const MIN_SCALE: f32 = 1.0e-3;
const MAX_SCALE: f32 = 64.0;
/// Room around a fitted graph, enough to clear the buttons in the stage's corners.
const FIT_PADDING_PX: f32 = 40.0;
const MIN_EXTENT: f32 = 1.0;
/// Fitting never magnifies beyond this, so two nodes do not fill the stage.
const MAX_FIT_SCALE: f32 = 2.5;
/// Bubbles may grow further: a small map should fill the stage and have room for its values.
pub(crate) const MAX_BUBBLE_FIT_SCALE: f32 = 4.5;
/// Share of the remaining distance the camera covers per frame.
const EASE: f32 = 0.28;
/// Offsets closer than this (px) and scales closer than this ratio count as arrived.
const ARRIVED_PX: f32 = 0.4;
const ARRIVED_RATIO: f32 = 0.002;

/// Orthographic 2D camera: `screen = world * scale + offset`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Camera {
    pub(crate) scale: f32,
    pub(crate) offset_x: f32,
    pub(crate) offset_y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
    /// Strip at the bottom (CSS px) covered by a legend or status bar; fitting stays above it.
    pub(crate) inset_bottom: f32,
    /// Selects the fit limit of bubbles instead of the one of dots.
    pub(crate) bubbles: bool,
}

impl Camera {
    pub(crate) fn new(width: f32, height: f32) -> Self {
        Self {
            scale: 1.0,
            offset_x: width * 0.5,
            offset_y: height * 0.5,
            width,
            height,
            inset_bottom: 0.0,
            bubbles: false,
        }
    }

    pub(crate) fn world_to_screen(&self, x: f32, y: f32) -> (f32, f32) {
        (
            x * self.scale + self.offset_x,
            y * self.scale + self.offset_y,
        )
    }

    pub(crate) fn screen_to_world(&self, sx: f32, sy: f32) -> (f32, f32) {
        (
            (sx - self.offset_x) / self.scale,
            (sy - self.offset_y) / self.scale,
        )
    }

    pub(crate) fn pan(&mut self, dx: f32, dy: f32) {
        self.offset_x += dx;
        self.offset_y += dy;
    }

    /// Multiplies the scale by `factor` (clamped) keeping screen point `(cx, cy)` fixed.
    pub(crate) fn zoom(&mut self, factor: f32, cx: f32, cy: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let next = (self.scale * factor).clamp(MIN_SCALE, MAX_SCALE);
        let applied = next / self.scale;
        self.offset_x = cx - (cx - self.offset_x) * applied;
        self.offset_y = cy - (cy - self.offset_y) * applied;
        self.scale = next;
    }

    /// Centres `[min_x, min_y, max_x, max_y]` and picks the largest scale that fits.
    pub(crate) fn fit(&mut self, bounds: [f32; 4]) {
        let [min_x, min_y, max_x, max_y] = bounds;
        let span_x = (max_x - min_x).max(MIN_EXTENT);
        let span_y = (max_y - min_y).max(MIN_EXTENT);
        let avail_x = (self.width - 2.0 * FIT_PADDING_PX).max(1.0);
        let clear_height = self.height - self.inset_bottom;
        let avail_y = (clear_height - 2.0 * FIT_PADDING_PX).max(1.0);
        let limit = if self.bubbles {
            MAX_BUBBLE_FIT_SCALE
        } else {
            MAX_FIT_SCALE
        };
        self.scale = (avail_x / span_x)
            .min(avail_y / span_y)
            .clamp(MIN_SCALE, limit);
        let centre_x = (min_x + max_x) * 0.5;
        let centre_y = (min_y + max_y) * 0.5;
        self.offset_x = self.width * 0.5 - centre_x * self.scale;
        self.offset_y = clear_height * 0.5 - centre_y * self.scale;
    }

    /// Puts the world point in the middle of the viewport.
    pub(crate) fn centre_on(&mut self, x: f32, y: f32) {
        self.offset_x = self.width * 0.5 - x * self.scale;
        self.offset_y = self.height * 0.5 - y * self.scale;
    }

    /// Moves one frame towards `target`; false once it has arrived.
    pub(crate) fn ease_towards(&mut self, target: &Camera) -> bool {
        let off = (target.offset_x - self.offset_x)
            .abs()
            .max((target.offset_y - self.offset_y).abs());
        let ratio = (target.scale / self.scale - 1.0).abs();
        if off < ARRIVED_PX && ratio < ARRIVED_RATIO {
            *self = *target;
            return false;
        }
        // Interpolating the world point at the centre keeps zooming from swinging sideways.
        let (cx, cy) = (self.width * 0.5, self.height * 0.5);
        let from = self.screen_to_world(cx, cy);
        let to = target.screen_to_world(cx, cy);
        self.scale *= (target.scale / self.scale).powf(EASE);
        self.centre_on(
            from.0 + (to.0 - from.0) * EASE,
            from.1 + (to.1 - from.1) * EASE,
        );
        true
    }

    /// Resizes the viewport keeping the world point at the centre fixed.
    pub(crate) fn resize(&mut self, width: f32, height: f32) {
        let (cx, cy) = self.screen_to_world(self.width * 0.5, self.height * 0.5);
        self.width = width;
        self.height = height;
        self.offset_x = width * 0.5 - cx * self.scale;
        self.offset_y = height * 0.5 - cy * self.scale;
    }
}

/// Node size multiplier that follows the zoom gently, so zoomed-out graphs stay readable.
pub(crate) fn node_scale(scale: f32) -> f32 {
    scale.max(MIN_SCALE).powf(0.4).clamp(0.55, 1.8)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f32 = 1.0e-3;

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < EPS
    }

    #[test]
    fn screen_world_roundtrip_returns_input() {
        let mut cam = Camera::new(800.0, 600.0);
        cam.zoom(2.5, 100.0, 50.0);
        cam.pan(13.0, -7.0);
        let (sx, sy) = cam.world_to_screen(12.5, -40.0);
        let (wx, wy) = cam.screen_to_world(sx, sy);
        assert!(near(wx, 12.5) && near(wy, -40.0));
    }

    #[test]
    fn zoom_keeps_anchor_point_fixed() {
        let mut cam = Camera::new(800.0, 600.0);
        cam.pan(31.0, 17.0);
        let anchor = (222.0, 333.0);
        let before = cam.screen_to_world(anchor.0, anchor.1);
        cam.zoom(1.7, anchor.0, anchor.1);
        let after = cam.screen_to_world(anchor.0, anchor.1);
        assert!(near(before.0, after.0) && near(before.1, after.1));
    }

    #[test]
    fn zoom_ignores_invalid_factor_and_clamps_scale() {
        let mut cam = Camera::new(100.0, 100.0);
        cam.zoom(f32::NAN, 0.0, 0.0);
        cam.zoom(-1.0, 0.0, 0.0);
        assert!(near(cam.scale, 1.0));
        cam.zoom(1.0e9, 50.0, 50.0);
        assert!(near(cam.scale, MAX_SCALE));
        cam.zoom(1.0e-12, 50.0, 50.0);
        assert!(near(cam.scale, MIN_SCALE));
    }

    #[test]
    fn fit_covers_bounds_inside_viewport() {
        let mut cam = Camera::new(800.0, 400.0);
        let bounds = [-500.0, -100.0, 700.0, 300.0];
        cam.fit(bounds);
        for (x, y) in [(bounds[0], bounds[1]), (bounds[2], bounds[3])] {
            let (sx, sy) = cam.world_to_screen(x, y);
            assert!((0.0..=800.0).contains(&sx) && (0.0..=400.0).contains(&sy));
        }
        let (cx, cy) = cam.world_to_screen(100.0, 100.0);
        assert!(near(cx, 400.0) && near(cy, 200.0));
    }

    #[test]
    fn fit_handles_single_point_bounds() {
        let mut cam = Camera::new(300.0, 300.0);
        cam.fit([5.0, 5.0, 5.0, 5.0]);
        assert!(cam.scale.is_finite() && cam.scale <= MAX_FIT_SCALE);
        let (sx, sy) = cam.world_to_screen(5.0, 5.0);
        assert!(near(sx, 150.0) && near(sy, 150.0));
    }

    #[test]
    fn resize_keeps_centre_world_point() {
        let mut cam = Camera::new(800.0, 600.0);
        cam.pan(40.0, -20.0);
        let centre = cam.screen_to_world(400.0, 300.0);
        cam.resize(400.0, 200.0);
        let after = cam.screen_to_world(200.0, 100.0);
        assert!(near(centre.0, after.0) && near(centre.1, after.1));
    }

    #[test]
    fn easing_arrives_at_the_target_and_then_rests() {
        let mut cam = Camera::new(800.0, 600.0);
        let mut target = cam;
        target.zoom(3.0, 100.0, 100.0);
        let mut frames = 0;
        while cam.ease_towards(&target) {
            frames += 1;
            assert!(frames < 100, "camera never arrived");
        }
        assert!(frames > 3);
        assert_eq!(cam, target);
        assert!(!cam.ease_towards(&target));
    }

    #[test]
    fn fit_does_not_magnify_tiny_graphs() {
        let mut cam = Camera::new(800.0, 600.0);
        cam.fit([0.0, 0.0, 10.0, 10.0]);
        assert!(near(cam.scale, MAX_FIT_SCALE));
    }

    #[test]
    fn fit_stays_above_the_covered_strip() {
        let mut cam = Camera::new(400.0, 600.0);
        cam.inset_bottom = 100.0;
        cam.fit([-50.0, -500.0, 50.0, 500.0]);
        assert!(cam.world_to_screen(0.0, 500.0).1 <= 500.0);
        assert!(cam.world_to_screen(0.0, -500.0).1 >= 0.0);
    }

    #[test]
    fn small_bubble_maps_fill_more_of_the_stage_than_dots() {
        let mut cam = Camera::new(1400.0, 700.0);
        cam.bubbles = true;
        cam.fit([0.0, 0.0, 10.0, 10.0]);
        assert!(near(cam.scale, MAX_BUBBLE_FIT_SCALE));
    }

    #[test]
    fn node_scale_is_bounded() {
        assert!(near(node_scale(1.0e-6), 0.55));
        assert!(near(node_scale(1.0e6), 1.8));
    }
}
