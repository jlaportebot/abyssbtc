//! Permutation-based Barnes-Hut quadtree.
//!
//! Every cell owns a contiguous range of `order` (a permutation of body ids), so leaves need no
//! per-leaf allocation. All buffers are reused across rebuilds.

use crate::{fade, repel_body, ForceCtx, Target};

/// Deepest level a cell may be split to; deeper leaves simply keep a larger body range.
pub(crate) const MAX_DEPTH: u32 = 24;
/// Cells with at most this many bodies stay leaves.
const LEAF_CAPACITY: usize = 4;
/// Each opened cell pushes 4 children and pops 1, so the live stack is at most 3 per level + 4.
const WALK_STACK_CAPACITY: usize = 3 * MAX_DEPTH as usize + 4;
/// Fractional padding added around the body bounding box for the root cell.
const ROOT_PADDING: f32 = 0.01;
/// Smallest root extent, so a single point still has a non-degenerate box.
const MIN_ROOT_SIZE: f32 = 1.0;
/// `first_child` value of a leaf (the root, index 0, is never anybody's child).
const NO_CHILD: u32 = 0;

/// Axis-aligned box of a cell.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Rect {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
}

impl Rect {
    fn mid(self) -> (f32, f32) {
        (
            (self.min_x + self.max_x) * 0.5,
            (self.min_y + self.max_y) * 0.5,
        )
    }

    /// Quadrant `q` (bit 1: right half, bit 0: bottom half).
    pub(crate) fn quadrant(self, q: usize) -> Rect {
        let (mx, my) = self.mid();
        let (min_x, max_x) = if q & 2 == 0 {
            (self.min_x, mx)
        } else {
            (mx, self.max_x)
        };
        let (min_y, max_y) = if q & 1 == 0 {
            (self.min_y, my)
        } else {
            (my, self.max_y)
        };
        Rect {
            min_x,
            min_y,
            max_x,
            max_y,
        }
    }

    fn distance_squared(self, x: f32, y: f32) -> f32 {
        let dx = (self.min_x - x).max(x - self.max_x).max(0.0);
        let dy = (self.min_y - y).max(y - self.max_y).max(0.0);
        dx * dx + dy * dy
    }

    fn width_squared(self) -> f32 {
        let width = (self.max_x - self.min_x).max(self.max_y - self.min_y);
        width * width
    }
}

/// A quadtree cell: summary mass plus the range of `order` it owns.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Cell {
    pub cx: f32,
    pub cy: f32,
    pub mass: f32,
    width_sq: f32,
    rect: Rect,
    first_child: u32,
    start: u32,
    len: u32,
}

impl Cell {
    fn new(rect: Rect, start: usize, len: usize) -> Self {
        Self {
            cx: 0.0,
            cy: 0.0,
            mass: 0.0,
            width_sq: rect.width_squared(),
            rect,
            first_child: NO_CHILD,
            start: start as u32,
            len: len as u32,
        }
    }

    /// True when no body of the cell can be within repulsion range of the target.
    fn out_of_reach(&self, me: &Target) -> bool {
        self.rect.distance_squared(me.x, me.y) >= me.range2
    }

    fn is_leaf(&self) -> bool {
        self.first_child == NO_CHILD
    }

    fn range(&self) -> std::ops::Range<usize> {
        self.start as usize..(self.start + self.len) as usize
    }
}

/// A body's data in tree order.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Body {
    pub x: f32,
    pub y: f32,
    pub mass: f32,
    pub id: u32,
}

/// A cell waiting to be split during the build.
struct Job {
    cell: u32,
    rect: Rect,
    depth: u32,
}

/// The reusable tree: cells, the body permutation and the build work list.
#[derive(Default)]
pub(crate) struct Tree {
    pub(crate) cells: Vec<Cell>,
    order: Vec<u32>,
    /// Bodies copied in `order` sequence so leaf scans read contiguous memory.
    bodies: Vec<Body>,
    root: Option<Rect>,
    work: Vec<Job>,
}

/// Moves the ids satisfying `pred` to the front of `ids`; returns how many there are.
fn partition_in_place(ids: &mut [u32], mut pred: impl FnMut(u32) -> bool) -> usize {
    let mut front = 0;
    for k in 0..ids.len() {
        if pred(ids[k]) {
            ids.swap(front, k);
            front += 1;
        }
    }
    front
}

/// Bounding box of all bodies, padded; `None` when there are no bodies.
fn root_rect(x: &[f32], y: &[f32]) -> Option<Rect> {
    let first = (*x.first()?, *y.first()?);
    let mut r = Rect {
        min_x: first.0,
        min_y: first.1,
        max_x: first.0,
        max_y: first.1,
    };
    for (&px, &py) in x.iter().zip(y) {
        r.min_x = r.min_x.min(px);
        r.max_x = r.max_x.max(px);
        r.min_y = r.min_y.min(py);
        r.max_y = r.max_y.max(py);
    }
    let size = (r.max_x - r.min_x)
        .max(r.max_y - r.min_y)
        .max(MIN_ROOT_SIZE);
    let pad = size * ROOT_PADDING;
    Some(Rect {
        min_x: r.min_x - pad,
        min_y: r.min_y - pad,
        max_x: r.max_x + pad,
        max_y: r.max_y + pad,
    })
}

impl Tree {
    /// Rebuilds the tree over the given bodies, reusing every buffer.
    pub(crate) fn build(&mut self, x: &[f32], y: &[f32], mass: &[f32]) {
        self.cells.clear();
        self.order.clear();
        self.work.clear();
        self.root = root_rect(x, y);
        let Some(root) = self.root else { return };
        self.order.extend(0..x.len() as u32);
        self.cells.push(Cell::new(root, 0, x.len()));
        self.work.push(Job {
            cell: 0,
            rect: root,
            depth: 0,
        });
        while let Some(job) = self.work.pop() {
            self.split(&job, x, y);
        }
        self.gather_bodies(x, y, mass);
        self.summarize();
    }

    fn gather_bodies(&mut self, x: &[f32], y: &[f32], mass: &[f32]) {
        self.bodies.clear();
        self.bodies.extend(self.order.iter().map(|&id| {
            let i = id as usize;
            Body {
                x: x[i],
                y: y[i],
                mass: mass[i],
                id,
            }
        }));
    }

    /// Splits an over-full cell into four children and queues the ones that still need it.
    fn split(&mut self, job: &Job, x: &[f32], y: &[f32]) {
        let cell = self.cells[job.cell as usize];
        if cell.len as usize <= LEAF_CAPACITY || job.depth >= MAX_DEPTH {
            return;
        }
        let (mx, my) = job.rect.mid();
        let ids = &mut self.order[cell.range()];
        let left = partition_in_place(ids, |i| x[i as usize] < mx);
        let (lo, hi) = ids.split_at_mut(left);
        let low_bottom = partition_in_place(lo, |i| y[i as usize] < my);
        let high_bottom = partition_in_place(hi, |i| y[i as usize] < my);
        let counts = [
            low_bottom,
            left - low_bottom,
            high_bottom,
            cell.len as usize - left - high_bottom,
        ];
        let first = self.cells.len();
        self.cells[job.cell as usize].first_child = first as u32;
        let mut start = cell.start as usize;
        for (q, &count) in counts.iter().enumerate() {
            let rect = job.rect.quadrant(q);
            self.cells.push(Cell::new(rect, start, count));
            if count > LEAF_CAPACITY {
                self.work.push(Job {
                    cell: (first + q) as u32,
                    rect,
                    depth: job.depth + 1,
                });
            }
            start += count;
        }
    }

    /// Total mass and centre of mass of every cell, children before parents.
    fn summarize(&mut self) {
        for ci in (0..self.cells.len()).rev() {
            let cell = self.cells[ci];
            let (m, wx, wy) = if cell.is_leaf() {
                self.leaf_moments(&cell)
            } else {
                self.child_moments(&cell)
            };
            if m > 0.0 {
                let c = &mut self.cells[ci];
                c.mass = m;
                c.cx = wx / m;
                c.cy = wy / m;
            }
        }
    }

    fn leaf_moments(&self, cell: &Cell) -> (f32, f32, f32) {
        let mut sums = (0.0, 0.0, 0.0);
        for b in &self.bodies[cell.range()] {
            sums.0 += b.mass;
            sums.1 += b.x * b.mass;
            sums.2 += b.y * b.mass;
        }
        sums
    }

    fn child_moments(&self, cell: &Cell) -> (f32, f32, f32) {
        let first = cell.first_child as usize;
        let mut sums = (0.0, 0.0, 0.0);
        for c in &self.cells[first..first + 4] {
            sums.0 += c.mass;
            sums.1 += c.cx * c.mass;
            sums.2 += c.cy * c.mass;
        }
        sums
    }

    /// Writes the Barnes-Hut repulsion on every body into `fx`/`fy` (indexed by body id).
    pub(crate) fn repulsion(&self, ctx: &ForceCtx, fx: &mut [f32], fy: &mut [f32]) {
        let mut stack = [0u32; WALK_STACK_CAPACITY];
        // Bodies are visited in tree order: neighbours in space share the same cache lines.
        for (slot, &i) in self.order.iter().enumerate() {
            let i = i as usize;
            let (ax, ay) = self.force_on(ctx, i, slot, &mut stack);
            fx[i] = ax;
            fy[i] = ay;
        }
    }

    fn force_on(
        &self,
        ctx: &ForceCtx,
        i: usize,
        slot: usize,
        stack: &mut [u32; WALK_STACK_CAPACITY],
    ) -> (f32, f32) {
        let me = Target::new(ctx, i);
        let (mut fx, mut fy) = (0.0, 0.0);
        stack[0] = 0;
        let mut len = 1;
        while len > 0 {
            len -= 1;
            let cell = &self.cells[stack[len] as usize];
            if cell.mass == 0.0 {
                continue;
            }
            let dx = me.x - cell.cx;
            let dy = me.y - cell.cy;
            let dist2 = dx * dx + dy * dy;
            let far = ctx.theta > 0.0 && cell.width_sq < ctx.theta * ctx.theta * dist2;
            if far && !cell.range().contains(&slot) {
                let coeff = me.kr_m * cell.mass / (dist2 + me.soft2) * fade(dist2, me.inv_range2);
                fx += coeff * dx;
                fy += coeff * dy;
                continue;
            }
            if cell.out_of_reach(&me) {
                continue;
            }
            if cell.is_leaf() {
                let (lx, ly) = self.leaf_force(ctx, &me, cell);
                fx += lx;
                fy += ly;
                continue;
            }
            let first = cell.first_child;
            for k in 0..4 {
                stack[len + k] = first + k as u32;
            }
            len += 4;
        }
        (fx, fy)
    }

    fn leaf_force(&self, ctx: &ForceCtx, me: &Target, cell: &Cell) -> (f32, f32) {
        let (mut fx, mut fy) = (0.0, 0.0);
        for other in &self.bodies[cell.range()] {
            if other.id as usize == me.id {
                continue;
            }
            let (ax, ay) = repel_body(ctx.seed, me, other);
            fx += ax;
            fy += ay;
        }
        (fx, fy)
    }

    /// Closest body to `(qx, qy)` within `max_dist`; ties go to the lowest id.
    pub(crate) fn nearest(
        &self,
        x: &[f32],
        y: &[f32],
        qx: f32,
        qy: f32,
        max_dist: f32,
    ) -> Option<u32> {
        let root = self.root?;
        let mut search = Search {
            tree: self,
            x,
            y,
            qx,
            qy,
            best_dist: max_dist,
            best_id: None,
        };
        search.visit(0, root);
        search.best_id
    }
}

/// State of one nearest-body query.
struct Search<'a> {
    tree: &'a Tree,
    x: &'a [f32],
    y: &'a [f32],
    qx: f32,
    qy: f32,
    best_dist: f32,
    best_id: Option<u32>,
}

impl Search<'_> {
    fn consider(&mut self, b: u32) {
        let i = b as usize;
        let d = (self.x[i] - self.qx).hypot(self.y[i] - self.qy);
        let ties_better = d == self.best_dist && self.best_id.is_none_or(|best| b < best);
        if d < self.best_dist || ties_better {
            self.best_dist = d;
            self.best_id = Some(b);
        }
    }

    fn visit(&mut self, ci: usize, rect: Rect) {
        if rect.distance_squared(self.qx, self.qy) > self.best_dist * self.best_dist {
            return;
        }
        let cell = self.tree.cells[ci];
        if cell.is_leaf() {
            for &b in &self.tree.order[cell.range()] {
                self.consider(b);
            }
            return;
        }
        let mut quads = [0usize, 1, 2, 3];
        let mut dist = [0.0f32; 4];
        for (q, d) in dist.iter_mut().enumerate() {
            let (mx, my) = rect.quadrant(q).mid();
            *d = (mx - self.qx).abs() + (my - self.qy).abs();
        }
        quads.sort_by(|a, b| dist[*a].total_cmp(&dist[*b]));
        for q in quads {
            self.visit(cell.first_child as usize + q, rect.quadrant(q));
        }
    }
}
