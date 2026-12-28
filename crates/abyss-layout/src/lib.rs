//! Barnes-Hut force-directed graph layout.
//!
//! Computes node positions for transaction-flow graphs (up to 5 000 nodes) using a
//! force-directed simulation with Barnes-Hut repulsion, a SoA arena layout and an
//! arena quadtree reused across steps. Deterministic, std-only, wasm-safe.

use std::cell::RefCell;

mod bubble;
mod flow;
mod modes;
mod seed;
mod topology;
mod tree;

pub use bubble::Side;
pub use modes::Mode;
use modes::Plan;
use tree::Tree;

/// Simulation parameters. Defaults are tuned so the spec tests pass and layouts look good.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Params {
    /// Repulsion coefficient `k_r`.
    pub repulsion: f32,
    /// Rest length `L` of an edge.
    pub spring_length: f32,
    /// Spring strength `k_s`.
    pub spring_strength: f32,
    /// Gravity coefficient `k_g`, pulling toward the origin.
    pub gravity: f32,
    /// Barnes-Hut opening angle.
    pub theta: f32,
    /// Fraction of velocity kept per step (0..1).
    pub damping: f32,
    /// Per-step displacement cap at alpha = 1.
    pub max_displacement: f32,
    /// Force softening `s`.
    pub softening: f32,
    /// `alpha *= 1 - alpha_decay` each step.
    pub alpha_decay: f32,
    /// Alpha never drops below this.
    pub alpha_min: f32,

    /// Deterministic jitter RNG seed.
    pub seed: u64,
    /// Which arrangement `step` works towards.
    pub mode: Mode,
    /// Repulsion fades to zero at this distance, so leaves are not pushed to a far rim.
    pub repulsion_range: f32,
    /// Width / height of the stage, used by the flow and bubble modes.
    pub aspect: f32,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            repulsion: 180.0,
            spring_length: 30.0,
            spring_strength: 0.3,
            gravity: 0.003,
            theta: 1.0,
            damping: 0.85,
            max_displacement: 20.0,
            softening: 1.0,
            alpha_decay: 0.01,
            alpha_min: 0.0004,
            seed: 0x9E3779B97F4A7C15,
            mode: Mode::Organic,
            repulsion_range: 280.0,
            aspect: 1.0,
        }
    }
}

/// Errors raised by the layout simulation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutError {
    /// The referenced node id does not exist.
    UnknownNode(u32),
    /// An edge from a node to itself was requested.
    SelfLoop(u32),
}

impl core::fmt::Display for LayoutError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            LayoutError::UnknownNode(id) => write!(f, "unknown node id: {id}"),
            LayoutError::SelfLoop(id) => write!(f, "self-loop on node id: {id}"),
        }
    }
}

impl std::error::Error for LayoutError {}

const COINCIDENT_EPS: f32 = 1e-3;
const MIN_MASS: f32 = 0.01;
const TAU: f32 = std::f32::consts::TAU;

/// Tiny deterministic xorshift/splitmix-style RNG (std-free, no time, no threads).
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        // Splitmix64 mixing so low-quality seeds still spread well.
        let mut s = seed.wrapping_add(0x9E3779B97F4A7C15);
        s = (s ^ (s >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        s = (s ^ (s >> 27)).wrapping_mul(0x94D049BB133111EB);
        s = s ^ (s >> 31);
        Self(s)
    }

    /// Returns a value in [0, 1).
    fn next_f32(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let x = self.0 ^ (self.0 >> 29);
        let x = (x ^ (x >> 32)) as f32;
        (x / (1u64 << 32) as f32).min(0.9999999)
    }
}

/// Force-directed layout with Barnes-Hut repulsion.
///
/// All state is stored in structure-of-arrays vectors. The quadtree is rebuilt
/// each step into reused buffers (no per-step allocation after warm-up).
pub struct Layout {
    params: Params,
    x: Vec<f32>,
    y: Vec<f32>,
    vx: Vec<f32>,
    vy: Vec<f32>,
    mass: Vec<f32>,
    pinned: Vec<bool>,
    fx: Vec<f32>,
    fy: Vec<f32>,
    src: Vec<u32>,
    dst: Vec<u32>,
    strength: Vec<f32>,
    radius: Vec<f32>,
    group: Vec<u32>,
    side: Vec<Side>,
    /// Derived from the edges; rebuilt when they change.
    plan: Plan,
    /// Interleaved [x0, y0, x1, y1, ...], always current.
    xy: Vec<f32>,
    alpha: f32,
    rng: Rng,
    /// Reused quadtree across steps. Interior mutability lets `nearest`
    /// (which takes `&self`) rebuild it lazily.
    tree: RefCell<Tree>,
}

impl Layout {
    /// Creates a new layout with the given parameters. Alpha starts at 1.0.
    pub fn new(params: Params) -> Self {
        Self {
            params,
            x: Vec::new(),
            y: Vec::new(),
            vx: Vec::new(),
            vy: Vec::new(),
            mass: Vec::new(),
            pinned: Vec::new(),
            fx: Vec::new(),
            fy: Vec::new(),
            src: Vec::new(),
            dst: Vec::new(),
            strength: Vec::new(),
            radius: Vec::new(),
            group: Vec::new(),
            side: Vec::new(),
            plan: Plan::default(),
            xy: Vec::new(),
            alpha: 1.0,
            rng: Rng::new(params.seed),
            tree: RefCell::new(Tree::default()),
        }
    }

    /// Returns the current parameters.
    pub fn params(&self) -> &Params {
        &self.params
    }

    /// Replaces the simulation parameters.
    pub fn set_params(&mut self, params: Params) {
        self.params = params;
        self.rng = Rng::new(params.seed);
    }

    /// Adds a node with the given mass.
    ///
    /// `near`: the node is placed within `spring_length` of that node (deterministic jitter).
    /// `None`: a phyllotaxis / golden-angle spiral position by id around the origin.
    /// Mass is clamped to >= 0.01 (non-finite -> 1.0). Sets `alpha = max(alpha, 0.5)`.
    ///
    /// Returns the new dense id (0, 1, 2, ...).
    pub fn add_node(&mut self, mass: f32, near: Option<u32>) -> Result<u32, LayoutError> {
        let id = self.x.len() as u32;
        if let Some(near) = near {
            self.node_index(near)?;
        }

        let mass = clamp_mass(mass);

        let (x, y) = match near {
            Some(near) => {
                let r = self.params.spring_length;
                let angle = self.rng.next_f32() * TAU;
                let rad = self.rng.next_f32() * r;
                (
                    self.x[near as usize] + angle.cos() * rad,
                    self.y[near as usize] + angle.sin() * rad,
                )
            }
            None => phyllotaxis(id),
        };

        self.x.push(x);
        self.y.push(y);
        self.vx.push(0.0);
        self.vy.push(0.0);
        self.mass.push(mass);
        self.pinned.push(false);
        self.radius.push(modes::DEFAULT_RADIUS);
        self.group.push(modes::NO_GROUP);
        self.side.push(Side::None);
        self.fx.push(0.0);
        self.fy.push(0.0);
        self.xy.push(x);
        self.xy.push(y);

        self.alpha = self.alpha.max(self.arrival_warmth());
        Ok(id)
    }

    /// Adds a spring edge between `a` and `b` scaled by `strength`. Sets `alpha = max(alpha, 0.5)`.
    pub fn add_edge(&mut self, a: u32, b: u32, strength: f32) -> Result<(), LayoutError> {
        let n = self.x.len() as u32;
        if a >= n {
            return Err(LayoutError::UnknownNode(a));
        }
        if b >= n {
            return Err(LayoutError::UnknownNode(b));
        }
        if a == b {
            return Err(LayoutError::SelfLoop(a));
        }
        self.src.push(a);
        self.dst.push(b);
        self.strength.push(strength);
        self.alpha = self.alpha.max(self.arrival_warmth());
        Ok(())
    }

    /// Sets the position of a node.
    pub fn set_position(&mut self, id: u32, x: f32, y: f32) -> Result<(), LayoutError> {
        let i = self.node_index(id)?;
        if !self.pinned[i] {
            self.plan.hand_placed = true;
        }
        self.move_to(i, sanitize(x), sanitize(y));
        Ok(())
    }

    /// Pins (or unpins) a node. Pinned nodes keep velocity zero and never move.
    pub fn set_pinned(&mut self, id: u32, pinned: bool) -> Result<(), LayoutError> {
        let i = self.node_index(id)?;
        self.pinned[i] = pinned;
        if pinned {
            self.vx[i] = 0.0;
            self.vy[i] = 0.0;
        }
        Ok(())
    }

    /// Reheats the simulation: `alpha = 1.0`.
    pub fn reheat(&mut self) {
        self.alpha = 1.0;
    }

    /// Returns the current alpha (temperature).
    pub fn alpha(&self) -> f32 {
        self.alpha
    }

    /// Runs one iteration; returns the largest displacement magnitude applied (0.0 when empty).
    pub fn step(&mut self) -> f32 {
        let n = self.x.len();
        if n == 0 {
            // Still cool alpha so an empty graph stepped by a driver terminates.
            self.cool();
            return 0.0;
        }

        self.prepare();
        let max_disp = match self.params.mode {
            Mode::Organic => self.organic_step(),
            Mode::Flow => self.flow_step(),
            Mode::Bubble => self.bubble_step(),
        };
        self.cool();
        max_disp
    }

    /// Returns the number of nodes.
    pub fn node_count(&self) -> usize {
        self.x.len()
    }

    /// Returns the number of edges.
    pub fn edge_count(&self) -> usize {
        self.src.len()
    }

    /// Returns the x coordinates.
    pub fn x(&self) -> &[f32] {
        &self.x
    }

    /// Returns the y coordinates.
    pub fn y(&self) -> &[f32] {
        &self.y
    }

    /// Returns interleaved [x0, y0, x1, y1, ...], always current.
    pub fn positions_xy(&self) -> &[f32] {
        &self.xy
    }

    /// Returns [min_x, min_y, max_x, max_y]; None when empty.
    pub fn bounds(&self) -> Option<[f32; 4]> {
        if self.x.is_empty() {
            return None;
        }
        let mut min_x = self.x[0];
        let mut min_y = self.y[0];
        let mut max_x = self.x[0];
        let mut max_y = self.y[0];
        for i in 1..self.x.len() {
            if self.x[i] < min_x {
                min_x = self.x[i];
            }
            if self.y[i] < min_y {
                min_y = self.y[i];
            }
            if self.x[i] > max_x {
                max_x = self.x[i];
            }
            if self.y[i] > max_y {
                max_y = self.y[i];
            }
        }
        Some([min_x, min_y, max_x, max_y])
    }

    /// Closest node with distance <= max_dist; ties -> lowest id.
    /// Uses the quadtree (rebuilt lazily) so it is not O(n) per query for large n.
    pub fn nearest(&self, qx: f32, qy: f32, max_dist: f32) -> Option<u32> {
        let n = self.x.len();
        if n == 0 {
            return None;
        }
        self.build_tree();
        self.tree
            .borrow()
            .nearest(&self.x, &self.y, qx, qy, max_dist)
    }

    /// Barnes-Hut repulsion only (no springs/gravity) at `params.theta`, written into fx/fy (len n).
    pub fn repulsion_forces(&mut self, fx: &mut [f32], fy: &mut [f32]) {
        let n = self.x.len();
        assert_eq!(
            fx.len(),
            n,
            "repulsion_forces: fx length must equal node count"
        );
        assert_eq!(
            fy.len(),
            n,
            "repulsion_forces: fy length must equal node count"
        );
        for v in fx.iter_mut() {
            *v = 0.0;
        }
        for v in fy.iter_mut() {
            *v = 0.0;
        }
        if n == 0 {
            return;
        }
        self.build_tree();
        let ctx = ForceCtx::new(&self.params, &self.x, &self.y, &self.mass);
        self.tree.borrow().repulsion(&ctx, fx, fy);
    }

    /// O(n^2) reference of exactly the same force law (used by tests to validate Barnes-Hut).
    pub fn repulsion_forces_exact(&self, fx: &mut [f32], fy: &mut [f32]) {
        let n = self.x.len();
        assert_eq!(
            fx.len(),
            n,
            "repulsion_forces_exact: fx length must equal node count"
        );
        assert_eq!(
            fy.len(),
            n,
            "repulsion_forces_exact: fy length must equal node count"
        );
        for v in fx.iter_mut() {
            *v = 0.0;
        }
        for v in fy.iter_mut() {
            *v = 0.0;
        }
        let soft = self.params.softening;
        let ss = soft * soft;
        let kr = self.params.repulsion;
        let inv_range2 = 1.0 / (self.params.repulsion_range * self.params.repulsion_range);
        for i in 0..n {
            let mi = self.mass[i];
            let px = self.x[i];
            let py = self.y[i];
            let mut fix = 0.0;
            let mut fiy = 0.0;
            for j in 0..n {
                if i == j {
                    continue;
                }
                let dx = px - self.x[j];
                let dy = py - self.y[j];
                let d2 = dx * dx + dy * dy;
                let mj = self.mass[j];
                if d2 < COINCIDENT_EPS * COINCIDENT_EPS {
                    // Coincident points: same deterministic push law as the tree.
                    let push = coincident_push(self.params.seed, i, j);
                    let denom = ss.max(1e-12);
                    fix += kr * mi * mj * push.0 / denom;
                    fiy += kr * mi * mj * push.1 / denom;
                    continue;
                }
                let coeff = kr * mi * mj / (d2 + ss) * fade(d2, inv_range2);
                fix += coeff * dx;
                fiy += coeff * dy;
            }
            fx[i] = fix;
            fy[i] = fiy;
        }
    }

    // ---- private helpers -------------------------------------------------

    fn node_index(&self, id: u32) -> Result<usize, LayoutError> {
        let n = self.x.len() as u32;
        if id >= n {
            return Err(LayoutError::UnknownNode(id));
        }
        Ok(id as usize)
    }

    // ---- quadtree --------------------------------------------------------

    /// Rebuilds the quadtree into the reused buffers.
    fn build_tree(&self) {
        self.tree.borrow_mut().build(&self.x, &self.y, &self.mass);
    }
}

/// Deterministic push direction for two coincident nodes i, j (derived from ids).
/// Antisymmetric: push(i, j) == -push(j, i), so total momentum is conserved.
fn coincident_push(seed: u64, i: usize, j: usize) -> (f32, f32) {
    let (lo, hi) = if i <= j { (i, j) } else { (j, i) };
    let mut s = seed
        .wrapping_add(lo as u64 * 31)
        .wrapping_add(hi as u64 * 17)
        .wrapping_add(0x9E3779B97F4A7C15);
    s = (s ^ (s >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    s = (s ^ (s >> 27)).wrapping_mul(0x94D049BB133111EB);
    s = s ^ (s >> 31);
    let unit = (s >> 40) as f32 / (1u32 << 24) as f32; // in [0, 1)
    let angle = unit * TAU;
    let (dx, dy) = (angle.cos(), angle.sin());
    if i > j {
        (-dx, -dy)
    } else {
        (dx, dy)
    }
}

/// Context for repulsion force computation, bundling the parameters and arrays
/// so `apply_cell_repulsion` stays within the argument-count lint.
struct ForceCtx<'a> {
    inv_range2: f32,
    range2: f32,
    soft: f32,
    kr: f32,
    theta: f32,
    seed: u64,
    x: &'a [f32],
    y: &'a [f32],
    mass: &'a [f32],
}

impl<'a> ForceCtx<'a> {
    fn new(params: &Params, x: &'a [f32], y: &'a [f32], mass: &'a [f32]) -> Self {
        Self {
            inv_range2: 1.0 / (params.repulsion_range * params.repulsion_range),
            range2: params.repulsion_range * params.repulsion_range,
            soft: params.softening,
            kr: params.repulsion,
            theta: params.theta,
            seed: params.seed,
            x,
            y,
            mass,
        }
    }
}

/// The body a force is computed for.
struct Target {
    id: usize,
    x: f32,
    y: f32,
    kr_m: f32,
    soft2: f32,
    range2: f32,
    inv_range2: f32,
}

impl Target {
    fn new(ctx: &ForceCtx, id: usize) -> Self {
        Self {
            id,
            x: ctx.x[id],
            y: ctx.y[id],
            kr_m: ctx.kr * ctx.mass[id],
            soft2: ctx.soft * ctx.soft,
            range2: ctx.range2,
            inv_range2: ctx.inv_range2,
        }
    }
}

/// Repulsion of body `j` on the target (caller ensures `j != target.id`), using the same
/// force law as the O(n^2) reference, including the coincident-point push.
#[inline(always)]
fn repel_body(seed: u64, me: &Target, other: &tree::Body) -> (f32, f32) {
    let dx = me.x - other.x;
    let dy = me.y - other.y;
    let d2 = dx * dx + dy * dy;
    let mj = other.mass;
    if d2 < COINCIDENT_EPS * COINCIDENT_EPS {
        let push = coincident_push(seed, me.id, other.id as usize);
        let denom = me.soft2.max(1e-12);
        return (me.kr_m * mj * push.0 / denom, me.kr_m * mj * push.1 / denom);
    }
    let coeff = me.kr_m * mj / (d2 + me.soft2) * fade(d2, me.inv_range2);
    (coeff * dx, coeff * dy)
}

/// Smooth cut-off of the repulsion: 1 at contact, 0 from `range` on.
#[inline(always)]
fn fade(d2: f32, inv_range2: f32) -> f32 {
    let t = (1.0 - d2 * inv_range2).max(0.0);
    t * t
}

/// Golden-angle (phyllotaxis) spiral position for node id `i` around the origin.
fn phyllotaxis(id: u32) -> (f32, f32) {
    const GOLDEN_ANGLE: f32 = 2.399_963_1; // pi * (3 - sqrt(5))
    const SCALE: f32 = 2.5;
    let i = id as f32;
    let angle = i * GOLDEN_ANGLE;
    let radius = SCALE * i.sqrt();
    (angle.cos() * radius, angle.sin() * radius)
}

/// Clamp mass to >= MIN_MASS; non-finite -> 1.0.
fn clamp_mass(mass: f32) -> f32 {
    if !mass.is_finite() {
        1.0
    } else if mass < MIN_MASS {
        MIN_MASS
    } else {
        mass
    }
}

/// Replace non-finite values with 0.0.
fn sanitize(v: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lcg_next(state: &mut u64) -> f32 {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((*state >> 40) as f32) / ((1u64 << 24) as f32)
    }

    fn scattered_layout(n: usize, side: f32, seed: u64) -> Layout {
        let mut layout = Layout::new(Params::default());
        let mut state = seed;
        for _ in 0..n {
            let id = layout.add_node(1.0, None).expect("valid test input");
            let (x, y) = (lcg_next(&mut state) * side, lcg_next(&mut state) * side);
            layout.set_position(id, x, y).expect("valid test input");
        }
        layout
    }

    #[test]
    fn returns_new_dense_ids_starting_at_zero() {
        let mut l = Layout::new(Params::default());
        assert_eq!(l.add_node(1.0, None).expect("valid test input"), 0);
        assert_eq!(l.add_node(1.0, None).expect("valid test input"), 1);
        assert_eq!(l.node_count(), 2);
    }

    #[test]
    fn clamps_mass_to_min_and_non_finite_to_one() {
        let mut l = Layout::new(Params::default());
        assert_eq!(l.add_node(0.0, None).expect("valid test input"), 0);
        assert!((l.mass[0] - MIN_MASS).abs() < 1e-6);
        assert_eq!(l.add_node(f32::NAN, None).expect("valid test input"), 1);
        assert_eq!(l.mass[1], 1.0);
        assert_eq!(
            l.add_node(f32::INFINITY, None).expect("valid test input"),
            2
        );
        assert_eq!(l.mass[2], 1.0);
        assert_eq!(l.add_node(5.0, None).expect("valid test input"), 3);
        assert_eq!(l.mass[3], 5.0);
    }

    #[test]
    fn add_node_near_unknown_node_is_error() {
        let mut l = Layout::new(Params::default());
        l.add_node(1.0, None).expect("valid test input");
        assert_eq!(l.add_node(1.0, Some(5)), Err(LayoutError::UnknownNode(5)));
    }

    #[test]
    fn add_edge_self_loop_and_unknown_are_errors() {
        let mut l = Layout::new(Params::default());
        l.add_node(1.0, None).expect("valid test input");
        l.add_node(1.0, None).expect("valid test input");
        assert_eq!(l.add_edge(0, 0, 1.0), Err(LayoutError::SelfLoop(0)));
        assert_eq!(l.add_edge(0, 5, 1.0), Err(LayoutError::UnknownNode(5)));
        assert_eq!(l.add_edge(5, 0, 1.0), Err(LayoutError::UnknownNode(5)));
        assert_eq!(l.edge_count(), 0);
    }

    #[test]
    fn set_position_and_set_pinned_reject_unknown() {
        let mut l = Layout::new(Params::default());
        l.add_node(1.0, None).expect("valid test input");
        assert_eq!(
            l.set_position(1, 0.0, 0.0),
            Err(LayoutError::UnknownNode(1))
        );
        assert_eq!(l.set_pinned(1, true), Err(LayoutError::UnknownNode(1)));
    }

    #[test]
    fn pinned_node_never_moves() {
        let mut l = Layout::new(Params::default());
        l.add_node(1.0, None).expect("valid test input");
        l.add_node(1.0, None).expect("valid test input");
        l.set_position(0, 10.0, 10.0).expect("valid test input");
        l.set_position(1, -10.0, -10.0).expect("valid test input");
        l.set_pinned(0, true).expect("valid test input");
        let before = (l.x[0], l.y[0]);
        for _ in 0..100 {
            l.step();
        }
        assert_eq!((l.x[0], l.y[0]), before);
    }

    #[test]
    fn alpha_decays_and_clamps_at_alpha_min() {
        let mut l = Layout::new(Params {
            alpha_decay: 0.5,
            alpha_min: 0.1,
            ..Params::default()
        });
        l.reheat();
        assert_eq!(l.alpha(), 1.0);
        l.step();
        assert!((l.alpha() - 0.5).abs() < 1e-6);
        for _ in 0..10 {
            l.step();
        }
        assert!((l.alpha() - 0.1).abs() < 1e-6);
    }

    #[test]
    fn add_node_and_edge_reheat_alpha_to_at_least_half() {
        let mut l = Layout::new(Params::default());
        l.add_node(1.0, None).expect("valid test input");
        l.add_node(1.0, None).expect("valid test input");
        l.add_edge(0, 1, 1.0).expect("valid test input");
        for _ in 0..1000 {
            l.step();
        }
        assert!(l.alpha() < 0.5);
        l.add_node(1.0, None).expect("valid test input");
        assert!(l.alpha() >= 0.5);
    }

    #[test]
    fn empty_layout_has_no_bounds_and_nearest_none() {
        let mut l = Layout::new(Params::default());
        assert_eq!(l.step(), 0.0);
        assert!(l.bounds().is_none());
        assert!(l.nearest(0.0, 0.0, 1e9).is_none());
        assert!(l.positions_xy().is_empty());
    }

    #[test]
    fn single_node_step_returns_zero_and_stays_finite() {
        let mut l = Layout::new(Params::default());
        l.add_node(1.0, None).expect("valid test input");
        assert_eq!(l.step(), 0.0);
        assert!(l.x[0].is_finite() && l.y[0].is_finite());
    }

    #[test]
    fn quadtree_root_has_mass_and_centre_of_mass() {
        let mut l = Layout::new(Params::default());
        l.add_node(2.0, None).expect("valid test input");
        l.set_position(0, 3.0, 4.0).expect("valid test input");
        l.build_tree();
        let root = l.tree.borrow().cells[0];
        assert!((root.mass - 2.0).abs() < 1e-6);
        assert!((root.cx - 3.0).abs() < 1e-6);
        assert!((root.cy - 4.0).abs() < 1e-6);
    }

    #[test]
    fn theta_zero_repulsion_matches_exact() {
        let mut l = scattered_layout(200, 500.0, 11);
        l.set_params(Params {
            theta: 0.0,
            ..Params::default()
        });
        let n = l.node_count();
        let (mut bx, mut by) = (vec![0.0; n], vec![0.0; n]);
        let (mut ex, mut ey) = (vec![0.0; n], vec![0.0; n]);
        l.repulsion_forces(&mut bx, &mut by);
        l.repulsion_forces_exact(&mut ex, &mut ey);
        for i in 0..n {
            let err = (bx[i] - ex[i]).hypot(by[i] - ey[i]);
            let scale = ex[i].hypot(ey[i]).max(1e-3);
            assert!(
                err / scale < 1e-3,
                "node {i}: theta=0 mismatch {err} (scale {scale})"
            );
        }
    }

    #[test]
    fn nearest_matches_brute_force_small() {
        let mut l = scattered_layout(100, 400.0, 3);
        for _ in 0..3 {
            l.step();
        }
        let queries = [(10.0, 20.0), (300.0, 100.0), (50.0, 50.0)];
        for (qx, qy) in queries {
            let mut best: Option<(f32, usize)> = None;
            for i in 0..l.node_count() {
                let d = (l.x[i] - qx).hypot(l.y[i] - qy);
                if d <= 25.0 && best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, i));
                }
            }
            assert_eq!(
                l.nearest(qx, qy, 25.0),
                best.map(|(_, id)| id as u32),
                "query ({qx}, {qy})"
            );
        }
    }

    #[test]
    fn nearest_returns_none_when_nothing_in_range() {
        let mut l = Layout::new(Params::default());
        l.add_node(1.0, None).expect("valid test input");
        l.set_position(0, 1000.0, 1000.0).expect("valid test input");
        assert!(l.nearest(0.0, 0.0, 1.0).is_none());
    }

    #[test]
    fn layout_error_display_text() {
        assert_eq!(
            LayoutError::UnknownNode(7).to_string(),
            "unknown node id: 7"
        );
        assert_eq!(
            LayoutError::SelfLoop(3).to_string(),
            "self-loop on node id: 3"
        );
    }

    #[test]
    fn identical_inputs_give_identical_layouts() {
        let mut a = Layout::new(Params::default());
        let mut b = Layout::new(Params::default());
        for _ in 0..10 {
            a.add_node(1.0, None).expect("valid test input");
            b.add_node(1.0, None).expect("valid test input");
        }
        a.add_edge(0, 9, 1.0).expect("valid test input");
        b.add_edge(0, 9, 1.0).expect("valid test input");
        for _ in 0..50 {
            a.step();
            b.step();
        }
        assert_eq!(a.positions_xy(), b.positions_xy());
    }

    #[test]
    fn positions_xy_is_interleaved_and_current() {
        let mut l = Layout::new(Params::default());
        l.add_node(1.0, None).expect("valid test input");
        l.add_node(1.0, None).expect("valid test input");
        l.set_position(1, 7.0, -3.0).expect("valid test input");
        assert_eq!(&l.positions_xy()[2..4], &[7.0, -3.0]);
        l.step();
        let xy = l.positions_xy();
        assert_eq!(xy.len(), 4);
        for i in 0..2 {
            assert_eq!((xy[2 * i], xy[2 * i + 1]), (l.x[i], l.y[i]));
        }
    }

    #[test]
    fn bounds_returns_none_when_empty_and_correct_box_otherwise() {
        let l = Layout::new(Params::default());
        assert!(l.bounds().is_none());
        let mut l2 = Layout::new(Params::default());
        l2.add_node(1.0, None).expect("valid test input");
        l2.set_position(0, -5.0, 9.0).expect("valid test input");
        assert_eq!(l2.bounds(), Some([-5.0, 9.0, -5.0, 9.0]));
    }

    #[test]
    fn step_on_empty_returns_zero() {
        let mut l = Layout::new(Params::default());
        assert_eq!(l.step(), 0.0);
        assert_eq!(l.node_count(), 0);
        assert_eq!(l.edge_count(), 0);
    }

    #[test]
    fn no_nan_inf_after_many_steps_on_scattered() {
        let mut l = scattered_layout(500, 1000.0, 7);
        for _ in 0..500 {
            l.step();
        }
        assert!(l.x.iter().all(|v| v.is_finite()));
        assert!(l.y.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn coincident_nodes_separate_without_nan() {
        let mut l = Layout::new(Params::default());
        for _ in 0..50 {
            l.add_node(1.0, None).expect("valid test input");
        }
        for id in 0..50 {
            l.set_position(id, 0.0, 0.0).expect("valid test input");
        }
        for _ in 0..60 {
            l.step();
        }
        assert!(l.positions_xy().iter().all(|v| v.is_finite()));
        let [min_x, min_y, max_x, max_y] = l.bounds().expect("bounds");
        assert!(
            (max_x - min_x).max(max_y - min_y) > 1.0,
            "coincident nodes never separated"
        );
    }

    #[test]
    fn barnes_hut_theta_zero_matches_exact_for_100_coincident_nodes() {
        let mut l = Layout::new(Params::default());
        for _ in 0..100 {
            l.add_node(1.0, None).expect("valid test input");
        }
        for id in 0..100 {
            l.set_position(id, 0.0, 0.0).expect("valid test input");
        }
        l.set_params(Params {
            theta: 0.0,
            ..Params::default()
        });
        let n = l.node_count();
        let (mut bx, mut by) = (vec![0.0; n], vec![0.0; n]);
        let (mut ex, mut ey) = (vec![0.0; n], vec![0.0; n]);
        l.repulsion_forces(&mut bx, &mut by);
        l.repulsion_forces_exact(&mut ex, &mut ey);
        for i in 0..n {
            let err = (bx[i] - ex[i]).hypot(by[i] - ey[i]);
            let scale = ex[i].hypot(ey[i]).max(1e-3);
            assert!(
                err / scale < 1e-3,
                "node {i}: theta=0 force differs from exact by {err} (scale {scale})"
            );
        }
        // Every body must be present in the tree: root mass is the total mass.
        l.build_tree();
        let root_mass = l.tree.borrow().cells[0].mass;
        assert!(
            (root_mass - 100.0).abs() < 1e-6,
            "root mass {root_mass} != 100"
        );
    }
}
