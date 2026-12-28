//! Layout quality on deterministic flow-shaped graphs: short edges, a filled disc instead of a
//! rim, and few crossings.

use abyss_layout::{Layout, Params};

const MAX_STEPS: usize = 6_000;
const SETTLED: f32 = 1.0e-6;
const MAX_EDGE_TO_RADIUS: f32 = 0.15;
const RIM: f32 = 0.85;
const MAX_RIM_FRACTION: f32 = 0.45;
const CROSSING_GAIN: usize = 5;
/// Crossings of the force law before the fix, measured by this same harness.
const BEFORE_TREE: usize = 865;
const BEFORE_MOCK: usize = 2757;
const BEFORE_HUBS: usize = 987;
const MOCK: &str = include_str!("data/mock-trace-500.txt");

type Edges = Vec<(u32, u32)>;

fn tree_500() -> Edges {
    let mut state = 17u64;
    (1..500u32)
        .map(|child| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let window = child.min(60);
            (child - 1 - (state >> 40) as u32 % window, child)
        })
        .collect()
}

fn mock_500() -> Edges {
    let mut edges: Edges = MOCK
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| {
            let mut it = l.split(' ').map(|v| v.parse::<u32>().expect("number"));
            (it.next().expect("source"), it.next().expect("target"))
        })
        .collect();
    edges.sort_by_key(|&(a, b)| a.max(b));
    edges
}

fn hubs() -> Edges {
    let mut edges = Edges::new();
    let mut next = 1;
    for _ in 0..5 {
        let hub = next;
        edges.push((0, hub));
        edges.extend((1..=80).map(|leaf| (hub, hub + leaf)));
        next += 81;
    }
    edges
}

/// Streams the graph in the way the trace page does: each node arrives near its first neighbour.
fn settle(edges: &Edges) -> Layout {
    let n = edges
        .iter()
        .map(|&(a, b)| a.max(b) + 1)
        .max()
        .expect("edges");
    let mut layout = Layout::new(Params::default());
    for id in 0..n {
        let near = edges
            .iter()
            .find(|&&(a, b)| a.max(b) == id)
            .map(|&(a, b)| a.min(b));
        layout.add_node(1.0, near).expect("node");
    }
    for &(a, b) in edges {
        layout.add_edge(a, b, 1.0).expect("edge");
    }
    let floor = layout.params().alpha_min + SETTLED;
    for _ in 0..MAX_STEPS {
        if layout.alpha() <= floor {
            break;
        }
        layout.step();
    }
    layout
}

struct Quality {
    edge_to_radius: f32,
    rim_fraction: f32,
    crossings: usize,
}

fn side(o: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
}

fn crossings(layout: &Layout, edges: &Edges) -> usize {
    let at = |i: u32| (layout.x()[i as usize], layout.y()[i as usize]);
    let mut count = 0;
    for (i, &(a, b)) in edges.iter().enumerate() {
        for &(c, d) in &edges[i + 1..] {
            if a == c || a == d || b == c || b == d {
                continue;
            }
            let (p, q, r, s) = (at(a), at(b), at(c), at(d));
            let split_first = side(p, q, r) * side(p, q, s) < 0.0;
            count += usize::from(split_first && side(r, s, p) * side(r, s, q) < 0.0);
        }
    }
    count
}

fn measure(edges: &Edges) -> Quality {
    let layout = settle(edges);
    let n = layout.node_count() as f32;
    let cx = layout.x().iter().sum::<f32>() / n;
    let cy = layout.y().iter().sum::<f32>() / n;
    let radii: Vec<f32> = layout
        .x()
        .iter()
        .zip(layout.y())
        .map(|(x, y)| (x - cx).hypot(y - cy))
        .collect();
    let radius = radii.iter().fold(0.0f32, |m, &r| m.max(r));
    let length = |&(a, b): &(u32, u32)| {
        let (a, b) = (a as usize, b as usize);
        (layout.x()[a] - layout.x()[b]).hypot(layout.y()[a] - layout.y()[b])
    };
    let mean = edges.iter().map(length).sum::<f32>() / edges.len() as f32;
    Quality {
        edge_to_radius: mean / radius,
        rim_fraction: radii.iter().filter(|&&r| r > RIM * radius).count() as f32 / n,
        crossings: crossings(&layout, edges),
    }
}

fn assert_readable(name: &str, edges: &Edges, before: usize) {
    let q = measure(edges);
    let report = format!(
        "{name}: edge/radius {:.3}, rim {:.3}, crossings {} (before {before})",
        q.edge_to_radius, q.rim_fraction, q.crossings
    );
    eprintln!("{report}");
    assert!(q.edge_to_radius < MAX_EDGE_TO_RADIUS, "{report}");
    assert!(q.rim_fraction < MAX_RIM_FRACTION, "{report}");
    assert!(q.crossings * CROSSING_GAIN <= before, "{report}");
}

#[test]
fn tree_of_500_nodes_is_readable() {
    assert_readable("tree", &tree_500(), BEFORE_TREE);
}

#[test]
fn mock_trace_graph_is_readable() {
    assert_readable("mock", &mock_500(), BEFORE_MOCK);
}

#[test]
fn five_hubs_with_eighty_leaves_are_readable() {
    assert_readable("hubs", &hubs(), BEFORE_HUBS);
}
