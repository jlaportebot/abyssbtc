//! Bubble packing: circles that never overlap, pulled together by group and towards the centre.
//! Collisions are found with a uniform grid, so a pass is linear in the number of nodes.

/// Gap kept between two bubbles, in world units.
pub(crate) const PADDING: f32 = 1.5;
const GOLDEN_ANGLE: f32 = 2.399_963_1;
/// Spread of a group's initial disc relative to the area of its bubbles.
const SEED_SPREAD: f32 = 1.05;
/// Growth of the group-packing spiral per radian, and its angular step.
const SPIRAL_PITCH: f32 = 4.0;
const SPIRAL_STEP: f32 = 0.6;

/// Where a bubble wants to sit relative to the middle of the map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Side {
    /// No preference.
    #[default]
    None,
    /// Left of the middle on a wide stage, above it on a tall one.
    Before,
    /// Right of the middle on a wide stage, below it on a tall one.
    After,
    /// Across the other axis: above on a wide stage, left on a tall one.
    Beside,
    /// The middle itself.
    Centre,
}

impl Side {
    /// Unit direction from the middle for a stage of the given width / height.
    pub(crate) fn direction(self, aspect: f32) -> (f32, f32) {
        let (main, cross) = match self {
            Side::None | Side::Centre => return (0.0, 0.0),
            Side::Before => (-1.0, 0.0),
            Side::After => (1.0, 0.0),
            Side::Beside => (0.0, -1.0),
        };
        if aspect >= 1.0 {
            (main, cross)
        } else {
            (cross, main)
        }
    }
}

/// Distance from the middle at which sided bubbles gather: the radius of one disc holding all.
pub(crate) fn side_reach(radius: &[f32]) -> f32 {
    radius
        .iter()
        .map(|r| (r + PADDING).powi(2))
        .sum::<f32>()
        .sqrt()
}

/// Moves each sided group of seeded positions, as a whole, over to its side.
pub(crate) fn seed_sides(at: &mut [(f32, f32)], side: &[Side], reach: f32, aspect: f32) {
    for wanted in [Side::Before, Side::After, Side::Beside, Side::Centre] {
        let members: Vec<usize> = (0..at.len()).filter(|&i| side[i] == wanted).collect();
        let count = members.len().max(1) as f32;
        let (sx, sy) = members
            .iter()
            .fold((0.0, 0.0), |s, &i| (s.0 + at[i].0, s.1 + at[i].1));
        let (dx, dy) = wanted.direction(aspect);
        let (mx, my) = (dx * reach - sx / count, dy * reach - sy / count);
        for &i in &members {
            at[i] = (at[i].0 + mx, at[i].1 + my);
        }
    }
}

/// Uniform grid over node ids (counting sort), reused between passes.
#[derive(Debug, Default)]
pub(crate) struct Grid {
    columns: usize,
    rows: usize,
    /// First slot of every cell in `ids`, plus one end marker.
    start: Vec<u32>,
    ids: Vec<u32>,
    cell_of: Vec<u32>,
}

/// Cells per node the grid may spend before it coarsens them.
const CELLS_PER_NODE: usize = 4;
/// Neighbour cells visited from each cell; the opposite half is covered from the other side.
const FORWARD: [(isize, isize); 4] = [(1, 0), (-1, 1), (0, 1), (1, 1)];

impl Grid {
    fn rebuild(&mut self, x: &[f32], y: &[f32], radius: &[f32]) {
        let low = |v: &[f32]| v.iter().fold(f32::MAX, |m, &a| m.min(a));
        let high = |v: &[f32]| v.iter().fold(f32::MIN, |m, &a| m.max(a));
        let (min_x, min_y) = (low(x), low(y));
        let (width, height) = (high(x) - min_x, high(y) - min_y);
        let widest = radius.iter().fold(1.0f32, |m, &r| m.max(r));
        let mut cell = 2.0 * widest + PADDING;
        let budget = (CELLS_PER_NODE * x.len()).max(16) as f32;
        cell = cell
            .max((width * height / budget).sqrt())
            .max(width.max(height) / budget);
        self.columns = (width / cell) as usize + 1;
        self.rows = (height / cell) as usize + 1;
        let columns = self.columns;
        self.cell_of.clear();
        self.cell_of.extend(x.iter().zip(y).map(|(&px, &py)| {
            (((py - min_y) / cell) as usize * columns + ((px - min_x) / cell) as usize) as u32
        }));
        self.sort_ids();
    }

    fn sort_ids(&mut self) {
        self.start.clear();
        self.start.resize(self.columns * self.rows + 1, 0);
        for &c in &self.cell_of {
            self.start[c as usize] += 1;
        }
        let mut end = 0;
        for slot in &mut self.start {
            end += *slot;
            *slot = end;
        }
        self.ids.resize(self.cell_of.len(), 0);
        for (i, &c) in self.cell_of.iter().enumerate().rev() {
            self.start[c as usize] -= 1;
            self.ids[self.start[c as usize] as usize] = i as u32;
        }
    }

    fn bucket(&self, column: usize, row: usize) -> &[u32] {
        let c = row * self.columns + column;
        &self.ids[self.start[c] as usize..self.start[c + 1] as usize]
    }
}

/// The arrays a collision pass works on.
pub(crate) struct Bodies<'a> {
    pub x: &'a mut [f32],
    pub y: &'a mut [f32],
    pub radius: &'a [f32],
    pub pinned: &'a [bool],
}

impl Bodies<'_> {
    /// Pushes apart one overlapping pair; small bubbles give way to big ones.
    fn separate(&mut self, i: usize, j: usize) {
        let (dx, dy) = (self.x[j] - self.x[i], self.y[j] - self.y[i]);
        let reach = self.radius[i] + self.radius[j] + PADDING;
        let d2 = dx * dx + dy * dy;
        if d2 >= reach * reach {
            return;
        }
        let (nx, ny, d) = if d2 > 1.0e-6 {
            let d = d2.sqrt();
            (dx / d, dy / d, d)
        } else {
            let angle = (i + j) as f32 * GOLDEN_ANGLE;
            (angle.cos(), angle.sin(), 0.0)
        };
        let weight = |k: usize| {
            if self.pinned[k] {
                0.0
            } else {
                1.0 / (self.radius[k] * self.radius[k])
            }
        };
        let (wi, wj) = (weight(i), weight(j));
        if wi + wj == 0.0 {
            return;
        }
        let push = (reach - d) / (wi + wj);
        self.x[i] -= nx * push * wi;
        self.y[i] -= ny * push * wi;
        self.x[j] += nx * push * wj;
        self.y[j] += ny * push * wj;
    }

    /// One relaxation pass over all pairs that are close enough to touch.
    pub(crate) fn collide(&mut self, grid: &mut Grid) {
        if self.x.is_empty() {
            return;
        }
        grid.rebuild(self.x, self.y, self.radius);
        for row in 0..grid.rows {
            for column in 0..grid.columns {
                self.collide_cell(grid, column, row);
            }
        }
    }

    fn collide_cell(&mut self, grid: &Grid, column: usize, row: usize) {
        let own = grid.bucket(column, row);
        for (k, &i) in own.iter().enumerate() {
            for &j in &own[k + 1..] {
                self.separate(i as usize, j as usize);
            }
        }
        for (dx, dy) in FORWARD {
            let (c, r) = (column.wrapping_add_signed(dx), row.wrapping_add_signed(dy));
            if c >= grid.columns || r >= grid.rows {
                continue;
            }
            for &i in own {
                for &j in grid.bucket(c, r) {
                    self.separate(i as usize, j as usize);
                }
            }
        }
    }
}

/// A group to be placed: its members (biggest first) and the disc that holds them.
struct Cluster {
    members: Vec<usize>,
    radius: f32,
}

fn clusters(radius: &[f32], group: &[u32]) -> Vec<Cluster> {
    let mut by_group = std::collections::BTreeMap::<(u32, usize), Vec<usize>>::new();
    for (i, &g) in group.iter().enumerate() {
        // Ungrouped nodes are clusters of their own.
        let own = if g == crate::modes::NO_GROUP { i } else { 0 };
        by_group.entry((g, own)).or_default().push(i);
    }
    let mut clusters: Vec<Cluster> = by_group
        .into_values()
        .map(|mut members| {
            members.sort_by(|&a, &b| radius[b].total_cmp(&radius[a]).then(a.cmp(&b)));
            let area: f32 = members.iter().map(|&i| (radius[i] + PADDING).powi(2)).sum();
            Cluster {
                members,
                radius: SEED_SPREAD * area.sqrt(),
            }
        })
        .collect();
    clusters.sort_by(|a, b| b.radius.total_cmp(&a.radius));
    clusters
}

/// Walks an ellipse-shaped spiral outwards until the disc no longer touches a placed one.
/// Discs come biggest first, so the walk resumes where the previous one stopped.
fn free_spot(placed: &[(f32, f32, f32)], radius: f32, stretch: f32, turn: &mut f32) -> (f32, f32) {
    loop {
        let distance = SPIRAL_PITCH * *turn;
        let (sin, cos) = turn.sin_cos();
        let (x, y) = (cos * distance * stretch, sin * distance / stretch);
        let clear = placed
            .iter()
            .all(|&(px, py, pr)| (x - px).hypot(y - py) >= pr + radius);
        if clear {
            return (x, y);
        }
        *turn += SPIRAL_STEP / (1.0 + distance / radius);
    }
}

/// Starting positions: each group fills its own disc (big bubbles in the middle) and the discs
/// are packed around the centre, stretched to the stage's `aspect`.
pub(crate) fn seed(radius: &[f32], group: &[u32], aspect: f32) -> Vec<(f32, f32)> {
    let stretch = aspect.sqrt();
    let mut at = vec![(0.0, 0.0); radius.len()];
    let mut placed = Vec::new();
    let mut turn = 0.0;
    for cluster in clusters(radius, group) {
        let (cx, cy) = free_spot(&placed, cluster.radius, stretch, &mut turn);
        placed.push((cx, cy, cluster.radius));
        let mut covered = 0.0f32;
        for (rank, &i) in cluster.members.iter().enumerate() {
            let distance = SEED_SPREAD * covered.sqrt();
            let angle = rank as f32 * GOLDEN_ANGLE;
            at[i] = (cx + angle.cos() * distance, cy + angle.sin() * distance);
            covered += (radius[i] + PADDING).powi(2);
        }
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collide_separates_coincident_bubbles_and_respects_pins() {
        let (mut x, mut y) = (vec![0.0, 0.0], vec![0.0, 0.0]);
        let mut bodies = Bodies {
            x: &mut x,
            y: &mut y,
            radius: &[5.0, 5.0],
            pinned: &[true, false],
        };
        bodies.collide(&mut Grid::default());
        assert_eq!((x[0], y[0]), (0.0, 0.0));
        assert!(x[1].hypot(y[1]) >= 10.0);
    }

    #[test]
    fn seeding_keeps_a_group_together_and_apart_from_others() {
        let group = [1, 2, 1, 2, 1, 2];
        let at = seed(&[9.0, 2.0, 9.0, 2.0, 9.0, 2.0], &group, 1.0);
        let gap = |a: usize, b: usize| (at[a].0 - at[b].0).hypot(at[a].1 - at[b].1);
        assert!(gap(1, 3) < gap(1, 2));
        assert_eq!(seed(&[5.0, 5.0], &[u32::MAX, u32::MAX], 1.6).len(), 2);
    }
}
