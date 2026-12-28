//! The three arrangements behind [`Mode`] and the per-graph data they share.

use crate::bubble::{self, Bodies, Grid, Side};
use crate::topology::{Topology, ROOT};
use crate::{clamp_mass, flow, seed, ForceCtx, Layout, LayoutError, COINCIDENT_EPS};

/// Bubble radius of a node nobody sized.
pub(crate) const DEFAULT_RADIUS: f32 = 8.0;
/// Group of a node nobody grouped.
pub(crate) const NO_GROUP: u32 = u32::MAX;
const MIN_RADIUS: f32 = 1.0;
const MAX_RADIUS: f32 = 200.0;
/// The graph is re-seeded when it grew by this factor since the last seeding.
const RESEED_GROWTH: f32 = 1.25;
/// Edges outside the spanning tree pull this much weaker, so merges do not fold the tree.
const CROSS_LINK_STRENGTH: f32 = 0.05;
/// Graphs above this size cool more slowly so that they have time to unfold.
const COOLING_REFERENCE_NODES: f32 = 300.0;
const SLOWEST_COOLING: f32 = 0.45;
/// Share of the remaining distance a flow node covers per step.
const FLOW_EASE: f32 = 0.12;
const ASPECT_TOLERANCE: f32 = 0.05;
const ASPECT_WARMTH: f32 = 0.3;
const DIRECT_COOLING: f32 = 3.0;
const SIDE_PULL: f32 = 0.09;
const CENTRE_PULL: f32 = 0.5;
const BUBBLE_GRAVITY: f32 = 0.05;
const BUBBLE_GROUP_PULL: f32 = 0.05;
/// How much more than the stage's aspect the pulls differ: collisions round a packing off again.
const BUBBLE_LEAN: f32 = 1.5;
const BUBBLE_SPRING: f32 = 0.004;
/// Farthest the pulls may move a bubble in one step, as a share of its radius. A faster squeeze
/// outruns the collision passes: bubbles pile up and every pass gets many times dearer.
const PULL_LIMIT: f32 = 0.08;
/// Temperature a held map is reheated to when nodes or links arrive: enough to make room.
pub(crate) const HELD_WARMTH: f32 = 0.25;
/// Fraction of the golden ratio, to spread newcomers along their side.
const GOLDEN_FRACTION: f32 = 0.618_034;
const COLLISION_PASSES: usize = 3;
/// Extra collision passes once the other forces have all but vanished.
const SETTLING_PASSES: usize = 12;
const SETTLING_ALPHA: f32 = 0.05;
/// Above this many bubbles one pass per step keeps the frame budget.
const LARGE_GRAPH: usize = 2_000;

/// Arrangement the simulation works towards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Force-directed tree that fans out from the root.
    #[default]
    Organic,
    /// Time runs left to right: one column per hop from the root.
    Flow,
    /// Sized circles without overlap, clustered by group.
    Bubble,
}

/// One edge as the organic simulation sees it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Spring {
    rest: f32,
    strength: f32,
    /// Share of the pull taken by the target end; the better connected end moves less.
    bias: f32,
}

/// Everything derived from the graph's shape.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    springs: Vec<Spring>,
    targets: Vec<(f32, f32)>,
    grid: Grid,
    nodes: usize,
    edges: usize,
    seeded_nodes: usize,
    seeded_edges: usize,
    /// The caller positioned free nodes itself: never re-seed over them.
    pub(crate) hand_placed: bool,
    /// The reader is looking at the map: growth and new sides must not rearrange it.
    pub(crate) held: bool,
}

impl Plan {
    fn grown(&self, nodes: usize, edges: usize) -> bool {
        let past = |now: usize, then: usize| now as f32 > then as f32 * RESEED_GROWTH;
        !self.hand_placed
            && !self.held
            && (past(nodes, self.seeded_nodes) || past(edges, self.seeded_edges))
    }
}

fn spring(topo: &Topology, a: usize, b: usize, length: f32) -> Spring {
    let (deg_a, deg_b) = (topo.degree(a) as f32, topo.degree(b) as f32);
    let below = if topo.parent[b] == a as u32 {
        Some(b)
    } else {
        (topo.parent[a] == b as u32).then_some(a)
    };
    let base = 1.0 / deg_a.min(deg_b).max(1.0);
    Spring {
        rest: below.map_or(length, |child| seed::reach(length, topo.size[child])),
        strength: if below.is_some() {
            base
        } else {
            base * CROSS_LINK_STRENGTH
        },
        bias: deg_a / (deg_a + deg_b),
    }
}

impl Layout {
    /// Switches the arrangement and reheats; the nodes travel from where they are.
    pub fn set_mode(&mut self, mode: Mode) {
        if mode == self.params.mode {
            return;
        }
        self.params.mode = mode;
        self.arrange();
    }

    /// From now on the nodes keep their places: growth does not seed the map again and a node
    /// given a side later starts at that side's rim. Ends with the next [`Layout::arrange`].
    pub fn hold(&mut self) {
        self.plan.held = true;
    }

    /// Forgets the links (before a new set is added); the nodes stay where they are.
    pub fn clear_edges(&mut self) {
        self.src.clear();
        self.dst.clear();
        self.strength.clear();
        self.plan.nodes = 0;
    }

    /// Temperature new nodes and links reheat to.
    pub(crate) fn arrival_warmth(&self) -> f32 {
        if self.plan.held {
            HELD_WARMTH
        } else {
            0.5
        }
    }

    /// Puts a newcomer of a held map just beyond everything on its side.
    fn place_at_rim(&mut self, i: usize) {
        let (dx, dy) = self.side[i].direction(self.params.aspect);
        if (dx, dy) == (0.0, 0.0) || self.pinned[i] {
            return;
        }
        let placed = 0..self.plan.nodes.min(self.x.len());
        let rim = placed
            .map(|k| self.x[k] * dx + self.y[k] * dy + self.radius[k])
            .fold(0.0, f32::max);
        let spread = (i as f32 * GOLDEN_FRACTION).fract() - 0.5;
        let across = spread * bubble::side_reach(&self.radius);
        let along = rim + self.radius[i];
        self.move_to(i, dx * along - dy * across, dy * along + dx * across);
    }

    /// Lays every unpinned node out afresh from the graph's shape and reheats.
    pub fn arrange(&mut self) {
        self.plan.hand_placed = false;
        self.plan.held = false;
        self.plan.nodes = 0;
        self.plan.seeded_nodes = 0;
        self.reheat();
    }

    /// Sets the stage's width / height for the flow and bubble modes. A flow layout is planned
    /// again when the shape changes noticeably.
    pub fn set_aspect(&mut self, aspect: f32) {
        if !aspect.is_finite() || aspect <= 0.0 {
            return;
        }
        let changed = (aspect - self.params.aspect).abs() > ASPECT_TOLERANCE * self.params.aspect;
        let turned = (aspect >= 1.0) != (self.params.aspect >= 1.0);
        self.params.aspect = aspect;
        let sided = self.side.iter().any(|&s| s != Side::None);
        if turned && sided && self.params.mode == Mode::Bubble {
            self.arrange();
        } else if changed && self.params.mode == Mode::Flow {
            self.plan.nodes = 0;
            self.warm(ASPECT_WARMTH);
        }
    }

    /// Sets which side of the bubble map a node is drawn towards.
    pub fn set_side(&mut self, id: u32, side: Side) -> Result<(), LayoutError> {
        let i = self.node_index(id)?;
        if self.side[i] != side {
            self.side[i] = side;
            if self.params.mode != Mode::Bubble {
                return Ok(());
            }
            if !self.plan.held {
                self.arrange();
            } else if i >= self.plan.nodes {
                self.place_at_rim(i);
            }
        }
        Ok(())
    }

    /// Reheats to at least `alpha` (at most 1.0), so a local change can relax without the whole
    /// graph starting over.
    pub fn warm(&mut self, alpha: f32) {
        self.alpha = self.alpha.max(alpha.min(1.0));
    }

    /// Sets a node's bubble radius in world units.
    pub fn set_radius(&mut self, id: u32, radius: f32) -> Result<(), LayoutError> {
        let i = self.node_index(id)?;
        self.radius[i] = clamp_mass(radius).clamp(MIN_RADIUS, MAX_RADIUS);
        Ok(())
    }

    /// Sets the group whose bubbles are kept together (`u32::MAX` = none).
    pub fn set_group(&mut self, id: u32, group: u32) -> Result<(), LayoutError> {
        let i = self.node_index(id)?;
        self.group[i] = group;
        Ok(())
    }

    pub(crate) fn move_to(&mut self, i: usize, x: f32, y: f32) {
        self.x[i] = x;
        self.y[i] = y;
        self.xy[2 * i] = x;
        self.xy[2 * i + 1] = y;
    }

    /// Alpha decays more slowly the larger the graph.
    pub(crate) fn cool(&mut self) {
        let size = COOLING_REFERENCE_NODES / (self.x.len() as f32).max(1.0);
        let mut decay = self.params.alpha_decay * size.sqrt().clamp(SLOWEST_COOLING, 1.0);
        if self.params.mode != Mode::Organic {
            // Bubbles are seeded nearly packed and flows glide to fixed targets: both need far
            // less time than a tree to unfold.
            decay *= DIRECT_COOLING;
        }
        self.alpha = (self.alpha * (1.0 - decay)).max(self.params.alpha_min);
    }

    /// Rebuilds the derived data after the graph changed, seeding positions when it grew a lot.
    pub(crate) fn prepare(&mut self) {
        let (nodes, edges) = (self.x.len(), self.src.len());
        if nodes == self.plan.nodes && edges == self.plan.edges {
            return;
        }
        let reseed = self.plan.grown(nodes, edges);
        let topo = Topology::build(nodes, &self.src, &self.dst);
        let length = self.params.spring_length;
        let ends = self.src.iter().zip(&self.dst);
        self.plan.springs = ends
            .map(|(&a, &b)| spring(&topo, a as usize, b as usize, length))
            .collect();
        if self.params.mode == Mode::Flow {
            self.plan.targets = flow::targets(&topo, length, self.params.aspect);
        }
        self.plan.nodes = nodes;
        self.plan.edges = edges;
        if reseed {
            self.reseed(&topo);
        }
    }

    fn reseed(&mut self, topo: &Topology) {
        let positions = match self.params.mode {
            Mode::Organic => seed::radial(topo, self.params.spring_length),
            Mode::Bubble => {
                let mut at = bubble::seed(&self.radius, &self.group, self.params.aspect);
                let reach = bubble::side_reach(&self.radius);
                bubble::seed_sides(&mut at, &self.side, reach, self.params.aspect);
                at
            }
            // Flow glides from the current positions to its targets.
            Mode::Flow => Vec::new(),
        };
        for (i, (x, y)) in positions.into_iter().enumerate() {
            if !self.pinned[i] {
                self.move_to(i, x, y);
                self.vx[i] = 0.0;
                self.vy[i] = 0.0;
            }
        }
        self.plan.seeded_nodes = self.plan.nodes;
        self.plan.seeded_edges = self.plan.edges;
        debug_assert!(topo.parent.first().is_none_or(|&p| p == ROOT));
    }

    pub(crate) fn organic_step(&mut self) -> f32 {
        self.fx.fill(0.0);
        self.fy.fill(0.0);
        self.apply_repulsion();
        self.apply_springs();
        self.apply_gravity();
        self.integrate()
    }

    fn apply_repulsion(&mut self) {
        self.build_tree();
        let ctx = ForceCtx::new(&self.params, &self.x, &self.y, &self.mass);
        self.tree
            .borrow()
            .repulsion(&ctx, &mut self.fx, &mut self.fy);
    }

    fn integrate(&mut self) -> f32 {
        let limit = self.params.max_displacement * self.alpha;
        // Forces fade with the temperature, so the layout comes to rest instead of jittering.
        let heat = self.alpha.sqrt();
        let mut max_disp = 0.0f32;
        for i in 0..self.x.len() {
            if self.pinned[i] {
                continue;
            }
            let m = self.mass[i];
            let mut vx = (self.vx[i] + self.fx[i] / m * heat) * self.params.damping;
            let mut vy = (self.vy[i] + self.fy[i] / m * heat) * self.params.damping;
            let mag = vx.hypot(vy);
            if mag > limit {
                vx *= limit / mag;
                vy *= limit / mag;
            }
            (self.vx[i], self.vy[i]) = (vx, vy);
            max_disp = max_disp.max(mag.min(limit));
            self.move_to(i, self.x[i] + vx, self.y[i] + vy);
        }
        max_disp
    }

    fn apply_springs(&mut self) {
        let ks = self.params.spring_strength;
        for (e, spring) in self.plan.springs.iter().enumerate() {
            let (a, b) = (self.src[e] as usize, self.dst[e] as usize);
            let (mut dx, mut dy) = (self.x[b] - self.x[a], self.y[b] - self.y[a]);
            let mut d = dx.hypot(dy);
            if d < COINCIDENT_EPS {
                // Coincident endpoints: push apart along a deterministic direction.
                let angle = (a as f32).sin() + (b as f32).cos();
                (dx, dy, d) = (
                    angle.cos() * COINCIDENT_EPS,
                    angle.sin() * COINCIDENT_EPS,
                    COINCIDENT_EPS,
                );
            }
            let coeff = 2.0 * ks * spring.strength * self.strength[e] * (d - spring.rest) / d;
            self.fx[a] += coeff * dx * (1.0 - spring.bias);
            self.fy[a] += coeff * dy * (1.0 - spring.bias);
            self.fx[b] -= coeff * dx * spring.bias;
            self.fy[b] -= coeff * dy * spring.bias;
        }
    }

    fn apply_gravity(&mut self) {
        let kg = self.params.gravity;
        for i in 0..self.x.len() {
            self.fx[i] -= kg * self.mass[i] * self.x[i];
            self.fy[i] -= kg * self.mass[i] * self.y[i];
        }
    }

    pub(crate) fn flow_step(&mut self) -> f32 {
        let mut max_disp = 0.0f32;
        for i in 0..self.plan.targets.len() {
            if self.pinned[i] {
                continue;
            }
            let (tx, ty) = self.plan.targets[i];
            let (dx, dy) = ((tx - self.x[i]) * FLOW_EASE, (ty - self.y[i]) * FLOW_EASE);
            max_disp = max_disp.max(dx.hypot(dy));
            self.move_to(i, self.x[i] + dx, self.y[i] + dy);
        }
        max_disp
    }

    /// Pulls towards the group and the centre (fading with alpha), then resolves overlaps.
    pub(crate) fn bubble_step(&mut self) -> f32 {
        self.fx.copy_from_slice(&self.x);
        self.fy.copy_from_slice(&self.y);
        self.pull_bubbles();
        self.limit_pulls();
        let settling = self.alpha < SETTLING_ALPHA;
        let large = self.x.len() > LARGE_GRAPH;
        let passes = match (large, settling) {
            (true, false) => 1,
            (false, true) => SETTLING_PASSES,
            _ => COLLISION_PASSES,
        };
        let mut bodies = Bodies {
            x: &mut self.x,
            y: &mut self.y,
            radius: &self.radius,
            pinned: &self.pinned,
        };
        for _ in 0..passes {
            bodies.collide(&mut self.plan.grid);
        }
        let mut max_disp = 0.0f32;
        for i in 0..self.x.len() {
            max_disp = max_disp.max((self.x[i] - self.fx[i]).hypot(self.y[i] - self.fy[i]));
            self.move_to(i, self.x[i], self.y[i]);
        }
        max_disp
    }

    /// Both pulls are weaker along the stage's longer side, so that the packing takes its shape.
    fn pull_bubbles(&mut self) {
        let centres = self.group_centres();
        let (gravity, group_pull) = (BUBBLE_GRAVITY * self.alpha, BUBBLE_GROUP_PULL * self.alpha);
        let lean = self.params.aspect.powf(BUBBLE_LEAN);
        for i in 0..self.x.len() {
            if self.pinned[i] {
                continue;
            }
            let (mut x, mut y) = (self.x[i], self.y[i]);
            if let Some(&(gx, gy)) = centres.get(&self.group[i]) {
                x += (gx - x) * group_pull / lean;
                y += (gy - y) * group_pull * lean;
            }
            self.x[i] = x - x * gravity / lean;
            self.y[i] = y - y * gravity * lean;
        }
        self.pull_links();
        self.pull_sides();
    }

    /// Shortens every move since the start of the step (kept in `fx` / `fy`) to [`PULL_LIMIT`].
    fn limit_pulls(&mut self) {
        for i in 0..self.x.len() {
            let (dx, dy) = (self.x[i] - self.fx[i], self.y[i] - self.fy[i]);
            let (moved, limit) = (dx.hypot(dy), PULL_LIMIT * self.radius[i]);
            if moved > limit {
                self.x[i] = self.fx[i] + dx * limit / moved;
                self.y[i] = self.fy[i] + dy * limit / moved;
            }
        }
    }

    /// Softly draws sided bubbles to their side along its axis, and the centre one to the middle.
    fn pull_sides(&mut self) {
        let (aspect, alpha) = (self.params.aspect, self.alpha);
        let reach = bubble::side_reach(&self.radius);
        for i in 0..self.x.len() {
            if self.pinned[i] || self.side[i] == Side::None {
                continue;
            }
            if self.side[i] == Side::Centre {
                self.x[i] -= self.x[i] * CENTRE_PULL * alpha;
                self.y[i] -= self.y[i] * CENTRE_PULL * alpha;
                continue;
            }
            let (dx, dy) = self.side[i].direction(aspect);
            if dx != 0.0 {
                self.x[i] += (dx * reach - self.x[i]) * SIDE_PULL * alpha;
            } else {
                self.y[i] += (dy * reach - self.y[i]) * SIDE_PULL * alpha;
            }
        }
    }

    fn pull_links(&mut self) {
        let k = BUBBLE_SPRING * self.alpha;
        for (&a, &b) in self.src.iter().zip(&self.dst) {
            let (a, b) = (a as usize, b as usize);
            let (dx, dy) = ((self.x[b] - self.x[a]) * k, (self.y[b] - self.y[a]) * k);
            if !self.pinned[a] {
                self.x[a] += dx;
                self.y[a] += dy;
            }
            if !self.pinned[b] {
                self.x[b] -= dx;
                self.y[b] -= dy;
            }
        }
    }

    fn group_centres(&self) -> std::collections::BTreeMap<u32, (f32, f32)> {
        let mut sums = std::collections::BTreeMap::new();
        for (i, &group) in self.group.iter().enumerate() {
            if group == NO_GROUP {
                continue;
            }
            let area = self.radius[i] * self.radius[i];
            let sum = sums.entry(group).or_insert((0.0, 0.0, 0.0));
            *sum = (
                sum.0 + self.x[i] * area,
                sum.1 + self.y[i] * area,
                sum.2 + area,
            );
        }
        sums.into_iter()
            .map(|(g, (x, y, a))| (g, (x / a, y / a)))
            .collect()
    }
}
