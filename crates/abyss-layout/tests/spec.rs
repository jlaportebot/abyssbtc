//! Orchestrator-owned acceptance tests for abyss-layout. Do not edit: verify.sh overwrites
//! this file with the campaign copy before every run.

use abyss_layout::{Layout, LayoutError, Params};

/// Deterministic LCG so the tests never depend on a random crate.
struct Lcg(u64);

impl Lcg {
    fn next_f32(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 40) as f32) / ((1u64 << 24) as f32)
    }
}

fn scattered(n: usize, side: f32, seed: u64) -> Layout {
    let mut layout = Layout::new(Params::default());
    let mut rng = Lcg(seed);
    for _ in 0..n {
        let id = layout.add_node(1.0, None).expect("add");
        let (x, y) = (rng.next_f32() * side, rng.next_f32() * side);
        layout.set_position(id, x, y).expect("position");
    }
    layout
}

fn path(n: u32) -> Layout {
    let mut layout = Layout::new(Params::default());
    for i in 0..n {
        let near = i.checked_sub(1);
        layout.add_node(1.0, near).expect("add");
    }
    for i in 1..n {
        layout.add_edge(i - 1, i, 1.0).expect("edge");
    }
    layout
}

fn run(layout: &mut Layout, steps: usize) -> f32 {
    let mut last = 0.0;
    for _ in 0..steps {
        last = layout.step();
    }
    last
}

fn dist(layout: &Layout, a: usize, b: usize) -> f32 {
    let (x, y) = (layout.x(), layout.y());
    ((x[a] - x[b]).powi(2) + (y[a] - y[b]).powi(2)).sqrt()
}

fn median(mut v: Vec<f32>) -> f32 {
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}

fn forces(layout: &mut Layout, exact: bool) -> (Vec<f32>, Vec<f32>) {
    let n = layout.node_count();
    let (mut fx, mut fy) = (vec![0.0; n], vec![0.0; n]);
    if exact {
        layout.repulsion_forces_exact(&mut fx, &mut fy);
    } else {
        layout.repulsion_forces(&mut fx, &mut fy);
    }
    (fx, fy)
}

/// Per-node |F_bh - F_exact| normalised by the mean exact magnitude: (median, p95).
fn bh_error(theta: f32, n: usize) -> (f32, f32) {
    let mut layout = scattered(n, 1000.0, 7);
    let (ex, ey) = forces(&mut layout, true);
    layout.set_params(Params {
        theta,
        ..Params::default()
    });
    let (bx, by) = forces(&mut layout, false);
    let mean = ex.iter().zip(&ey).map(|(x, y)| x.hypot(*y)).sum::<f32>() / n as f32;
    assert!(
        mean.is_finite() && mean > 0.0,
        "exact forces must be finite and non-zero"
    );
    let mut errs: Vec<f32> = (0..n)
        .map(|i| (bx[i] - ex[i]).hypot(by[i] - ey[i]) / mean)
        .collect();
    errs.sort_by(f32::total_cmp);
    (errs[n / 2], errs[n * 95 / 100])
}

#[test]
fn empty_layout_is_inert() {
    let mut layout = Layout::new(Params::default());
    assert_eq!(layout.step(), 0.0);
    assert_eq!(layout.node_count(), 0);
    assert_eq!(layout.edge_count(), 0);
    assert!(layout.bounds().is_none());
    assert!(layout.nearest(0.0, 0.0, 1e9).is_none());
    assert!(layout.positions_xy().is_empty());
}

#[test]
fn single_node_stays_finite() {
    let mut layout = Layout::new(Params::default());
    layout.add_node(1.0, None).expect("add");
    run(&mut layout, 200);
    assert!(layout.x()[0].is_finite() && layout.y()[0].is_finite());
}

#[test]
fn coincident_nodes_separate_without_nan() {
    let mut layout = Layout::new(Params::default());
    for _ in 0..50 {
        layout.add_node(1.0, None).expect("add");
    }
    for id in 0..50 {
        layout.set_position(id, 0.0, 0.0).expect("position");
    }
    run(&mut layout, 60);
    assert!(
        layout.positions_xy().iter().all(|v| v.is_finite()),
        "NaN/inf after coincident start"
    );
    let [min_x, min_y, max_x, max_y] = layout.bounds().expect("bounds");
    assert!(
        (max_x - min_x).max(max_y - min_y) > 1.0,
        "coincident nodes never separated"
    );
}

#[test]
fn empty_layout_still_cools() {
    let mut layout = Layout::new(Params::default());
    layout.reheat();
    let before = layout.alpha();
    assert_eq!(layout.step(), 0.0);
    assert!(
        layout.alpha() < before,
        "alpha must decay on an empty layout, or a driver stepping while alpha > alpha_min never idles"
    );
}

#[test]
fn depth_cap_overflow_keeps_every_body() {
    let mut layout = Layout::new(Params {
        theta: 0.0,
        ..Params::default()
    });
    for _ in 0..101 {
        layout.add_node(1.0, None).expect("add");
    }
    for id in 0..100 {
        layout.set_position(id, 5.0, 5.0).expect("position");
    }
    layout.set_position(100, 400.0, 300.0).expect("position");
    let (ex, ey) = forces(&mut layout, true);
    let (bx, by) = forces(&mut layout, false);
    for i in 0..101 {
        let scale = ex[i].hypot(ey[i]).max(1e-3);
        let err = (bx[i] - ex[i]).hypot(by[i] - ey[i]) / scale;
        assert!(
            err < 1e-3,
            "node {i}: a body lost at the depth cap changes the force by {err}"
        );
    }
}

#[test]
fn barnes_hut_with_theta_zero_matches_exact() {
    let mut layout = scattered(300, 500.0, 11);
    layout.set_params(Params {
        theta: 0.0,
        ..Params::default()
    });
    let (ex, ey) = forces(&mut layout, true);
    let (bx, by) = forces(&mut layout, false);
    for i in 0..300 {
        let scale = ex[i].hypot(ey[i]).max(1e-3);
        let err = (bx[i] - ex[i]).hypot(by[i] - ey[i]) / scale;
        assert!(
            err < 1e-3,
            "node {i}: theta=0 force differs from exact by {err}"
        );
    }
}

#[test]
fn barnes_hut_error_is_small_and_grows_with_theta() {
    let (median_08, p95_08) = bh_error(0.8, 2000);
    assert!(
        median_08 < 0.10 && p95_08 < 0.25,
        "theta 0.8 error too large: median {median_08}, p95 {p95_08}"
    );
    let (median_05, _) = bh_error(0.5, 2000);
    let (median_12, _) = bh_error(1.2, 2000);
    assert!(
        median_05 < median_12,
        "error must grow with theta: {median_05} vs {median_12}"
    );
}

#[test]
fn path_graph_converges_and_untangles() {
    let mut layout = path(30);
    let last = run(&mut layout, 2000);
    assert!(last < 0.01, "still moving after 2000 steps: {last}");
    let edges: Vec<f32> = (1..30).map(|i| dist(&layout, i - 1, i)).collect();
    let edge_median = median(edges);
    assert!(
        dist(&layout, 0, 29) > 8.0 * edge_median,
        "path did not untangle"
    );
    let mut pairs = Vec::new();
    for a in 0..30 {
        for b in (a + 1)..30 {
            pairs.push(dist(&layout, a, b));
        }
    }
    assert!(
        edge_median < 0.5 * median(pairs),
        "connected nodes are not closer than random pairs"
    );
}

#[test]
fn disconnected_cliques_form_separate_groups() {
    let mut layout = scattered(40, 200.0, 21);
    for group in [0u32, 20] {
        for a in group..group + 20 {
            for b in (a + 1)..group + 20 {
                layout.add_edge(a, b, 1.0).expect("edge");
            }
        }
    }
    run(&mut layout, 1500);
    let centroid = |r: std::ops::Range<usize>| {
        let n = r.len() as f32;
        let (sx, sy) = r.fold((0.0, 0.0), |(sx, sy), i| {
            (sx + layout.x()[i], sy + layout.y()[i])
        });
        (sx / n, sy / n)
    };
    let radius = |r: std::ops::Range<usize>, c: (f32, f32)| {
        let n = r.len() as f32;
        r.map(|i| (layout.x()[i] - c.0).hypot(layout.y()[i] - c.1))
            .sum::<f32>()
            / n
    };
    let (ca, cb) = (centroid(0..20), centroid(20..40));
    let (ra, rb) = (radius(0..20, ca), radius(20..40, cb));
    let gap = (ca.0 - cb.0).hypot(ca.1 - cb.1);
    assert!(
        gap > ra + rb,
        "cliques overlap: centroid gap {gap}, radii {ra} + {rb}"
    );
}

#[test]
fn pinned_nodes_do_not_move() {
    let mut layout = path(10);
    layout.set_position(4, 123.0, -45.0).expect("position");
    layout.set_pinned(4, true).expect("pin");
    let before: Vec<f32> = layout.positions_xy().to_vec();
    run(&mut layout, 100);
    assert_eq!((layout.x()[4], layout.y()[4]), (123.0, -45.0));
    assert_ne!(
        before,
        layout.positions_xy().to_vec(),
        "unpinned nodes should move"
    );
}

#[test]
fn nearest_matches_brute_force() {
    let mut layout = scattered(500, 400.0, 3);
    run(&mut layout, 5);
    let mut rng = Lcg(99);
    let max_dist = 25.0;
    for _ in 0..300 {
        let (qx, qy) = (rng.next_f32() * 500.0 - 50.0, rng.next_f32() * 500.0 - 50.0);
        let mut best: Option<(f32, u32)> = None;
        for i in 0..layout.node_count() {
            let d = (layout.x()[i] - qx).hypot(layout.y()[i] - qy);
            if d <= max_dist && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, i as u32));
            }
        }
        assert_eq!(
            layout.nearest(qx, qy, max_dist),
            best.map(|(_, id)| id),
            "query ({qx}, {qy})"
        );
    }
}

#[test]
fn new_node_starts_near_its_neighbour_and_reheats() {
    let mut layout = path(20);
    run(&mut layout, 600);
    assert!(
        layout.alpha() < 0.5,
        "alpha should cool: {}",
        layout.alpha()
    );
    let id = layout.add_node(1.0, Some(5)).expect("add");
    assert_eq!(id, 20);
    let spring = layout.params().spring_length;
    assert!(
        dist(&layout, 5, 20) <= 2.0 * spring,
        "new node placed far from its neighbour"
    );
    assert!(
        layout.alpha() >= 0.5,
        "add_node must reheat to at least 0.5"
    );
    layout.reheat();
    assert_eq!(layout.alpha(), 1.0);
}

#[test]
fn invalid_ids_are_errors() {
    let mut layout = path(3);
    assert_eq!(
        layout.add_node(1.0, Some(3)),
        Err(LayoutError::UnknownNode(3))
    );
    assert_eq!(layout.add_edge(0, 9, 1.0), Err(LayoutError::UnknownNode(9)));
    assert_eq!(layout.add_edge(1, 1, 1.0), Err(LayoutError::SelfLoop(1)));
    assert_eq!(
        layout.set_position(7, 0.0, 0.0),
        Err(LayoutError::UnknownNode(7))
    );
    assert_eq!(layout.set_pinned(8, true), Err(LayoutError::UnknownNode(8)));
    assert_eq!(layout.edge_count(), 2);
}

#[test]
fn positions_xy_is_interleaved_and_current() {
    let mut layout = path(6);
    layout.set_position(3, 10.0, -4.0).expect("position");
    assert_eq!(&layout.positions_xy()[6..8], &[10.0, -4.0]);
    run(&mut layout, 3);
    let xy = layout.positions_xy();
    assert_eq!(xy.len(), 12);
    for i in 0..6 {
        assert_eq!((xy[2 * i], xy[2 * i + 1]), (layout.x()[i], layout.y()[i]));
    }
}

#[test]
fn identical_inputs_give_identical_layouts() {
    let (mut a, mut b) = (path(40), path(40));
    a.add_edge(0, 39, 0.5).expect("edge");
    b.add_edge(0, 39, 0.5).expect("edge");
    run(&mut a, 200);
    run(&mut b, 200);
    assert_eq!(a.positions_xy(), b.positions_xy());
}

#[test]
#[ignore = "bench: cargo test -p abyss-layout --release -- --ignored --nocapture"]
fn bench_5000_nodes_10000_edges() {
    let n = 5000u32;
    let mut layout = Layout::new(Params::default());
    for i in 0..n {
        layout.add_node(1.0, (i > 0).then_some(i / 2)).expect("add");
    }
    let mut rng = Lcg(5);
    for i in 1..n {
        layout.add_edge(i / 2, i, 1.0).expect("tree edge");
        let other = (rng.next_f32() * n as f32) as u32 % n;
        if other != i {
            layout.add_edge(i, other, 0.3).expect("extra edge");
        }
    }
    run(&mut layout, 20);
    let mut times: Vec<f32> = (0..50)
        .map(|_| {
            let t = std::time::Instant::now();
            layout.step();
            t.elapsed().as_secs_f32() * 1000.0
        })
        .collect();
    times.sort_by(f32::total_cmp);
    let (p50, p95) = (times[25], times[47]);
    eprintln!(
        "BENCH layout step n=5000 e={}: p50 {p50:.2} ms, p95 {p95:.2} ms",
        layout.edge_count()
    );
    assert!(p50 < 8.0, "step p50 {p50} ms exceeds the 8 ms budget");
}
