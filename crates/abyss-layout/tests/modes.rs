//! Acceptance tests of the flow and bubble arrangements.

use abyss_layout::{Layout, LayoutError, Mode, Params, Side};

const MOCK: &str = include_str!("data/mock-trace-500.txt");
const MAX_OVERLAP: f32 = 0.02;
const GROUPS: u32 = 8;

fn mock_edges() -> Vec<(u32, u32)> {
    let lines = MOCK.lines().filter(|l| !l.starts_with('#'));
    lines
        .map(|l| {
            let mut it = l.split(' ').map(|v| v.parse::<u32>().expect("number"));
            (it.next().expect("source"), it.next().expect("target"))
        })
        .collect()
}

fn graph(mode: Mode, nodes: u32, edges: &[(u32, u32)]) -> Layout {
    let mut layout = Layout::new(Params {
        mode,
        aspect: 1.6,
        ..Params::default()
    });
    for id in 0..nodes {
        layout.add_node(1.0, None).expect("node");
        layout
            .set_radius(id, 4.0 + (id * 7 % 23) as f32)
            .expect("radius");
        layout.set_group(id, id % GROUPS).expect("group");
    }
    for &(a, b) in edges {
        layout.add_edge(a, b, 1.0).expect("edge");
    }
    layout
}

fn settle(layout: &mut Layout) {
    for _ in 0..6_000 {
        if layout.alpha() <= layout.params().alpha_min + 1.0e-6 {
            return;
        }
        layout.step();
    }
    panic!("never settled");
}

/// Deepest penetration of any pair, relative to the sum of its radii.
fn worst_overlap(layout: &Layout, radius: impl Fn(u32) -> f32) -> f32 {
    let (x, y) = (layout.x(), layout.y());
    let mut worst = 0.0f32;
    for i in 0..x.len() {
        for j in i + 1..x.len() {
            let reach = radius(i as u32) + radius(j as u32);
            let distance = (x[i] - x[j]).hypot(y[i] - y[j]);
            worst = worst.max((reach - distance) / reach);
        }
    }
    worst
}

fn mock_radius(id: u32) -> f32 {
    4.0 + (id * 7 % 23) as f32
}

#[test]
fn settled_bubbles_do_not_overlap() {
    let mut layout = graph(Mode::Bubble, 500, &mock_edges());
    settle(&mut layout);
    let worst = worst_overlap(&layout, mock_radius);
    assert!(worst <= MAX_OVERLAP, "overlap {worst}");
}

#[test]
fn bubbles_of_a_group_sit_together_and_stay_compact() {
    let mut layout = graph(Mode::Bubble, 400, &[]);
    settle(&mut layout);
    let (x, y) = (layout.x(), layout.y());
    let (mut same, mut other) = ((0.0, 0), (0.0, 0));
    for i in 0..400 {
        for j in i + 1..400 {
            let d = (x[i] - x[j]).hypot(y[i] - y[j]);
            let bucket = if i as u32 % GROUPS == j as u32 % GROUPS {
                &mut same
            } else {
                &mut other
            };
            *bucket = (bucket.0 + d, bucket.1 + 1);
        }
    }
    let (same, other) = (same.0 / same.1 as f32, other.0 / other.1 as f32);
    assert!(same < 0.6 * other, "same group {same}, other {other}");
    let area: f32 = (0..400)
        .map(|i| std::f32::consts::PI * mock_radius(i).powi(2))
        .sum();
    let [a, b, c, d] = layout.bounds().expect("bounds");
    assert!(area / ((c - a) * (d - b)) > 0.3, "packing too loose");
}

#[test]
fn flow_columns_run_left_to_right_along_the_edges() {
    let edges = mock_edges();
    let mut layout = graph(Mode::Flow, 500, &edges);
    settle(&mut layout);
    let x = layout.x();
    let forward = edges
        .iter()
        .filter(|&&(a, b)| x[b as usize] > x[a as usize])
        .count();
    assert!(
        forward * 20 > edges.len() * 19,
        "{forward} of {} edges run forward",
        edges.len()
    );
    let [a, b, c, d] = layout.bounds().expect("bounds");
    let shape = (c - a) / (d - b);
    assert!(
        (1.0..2.6).contains(&shape),
        "shape {shape} does not suit a 1.6 stage"
    );
}

#[test]
fn flow_keeps_a_tree_free_of_crossings() {
    let edges: Vec<(u32, u32)> = (1..200).map(|child| ((child - 1) / 3, child)).collect();
    let mut layout = graph(Mode::Flow, 200, &edges);
    settle(&mut layout);
    let at = |i: u32| (layout.x()[i as usize], layout.y()[i as usize]);
    for &(a, b) in &edges {
        for &(c, d) in &edges {
            let same_column = at(a).0 == at(c).0 && a != c;
            assert!(
                !same_column || (at(a).1 - at(c).1) * (at(b).1 - at(d).1) >= 0.0,
                "{a}-{b} crosses {c}-{d}"
            );
        }
    }
}

#[test]
fn switching_mode_reheats_and_moves_to_the_new_arrangement() {
    let edges = mock_edges();
    let mut layout = graph(Mode::Organic, 500, &edges);
    settle(&mut layout);
    let before = layout.positions_xy().to_vec();
    layout.set_mode(Mode::Organic);
    assert!(layout.alpha() < 0.5, "same mode must not reheat");
    for mode in [Mode::Flow, Mode::Bubble, Mode::Organic] {
        layout.set_mode(mode);
        assert_eq!(layout.alpha(), 1.0);
        settle(&mut layout);
        assert_eq!(layout.params().mode, mode);
    }
    assert_eq!(before.len(), layout.positions_xy().len());
}

#[test]
fn pinned_nodes_stay_put_in_every_mode() {
    for mode in [Mode::Organic, Mode::Flow, Mode::Bubble] {
        let mut layout = graph(mode, 50, &[(0, 1), (1, 2), (0, 3)]);
        layout.set_pinned(2, true).expect("pin");
        layout.set_position(2, 321.0, -123.0).expect("place");
        settle(&mut layout);
        assert_eq!((layout.x()[2], layout.y()[2]), (321.0, -123.0), "{mode:?}");
    }
}

#[test]
fn radius_group_and_aspect_reject_bad_input() {
    let mut layout = graph(Mode::Bubble, 2, &[]);
    assert_eq!(layout.set_radius(9, 1.0), Err(LayoutError::UnknownNode(9)));
    assert_eq!(layout.set_group(9, 1), Err(LayoutError::UnknownNode(9)));
    layout.set_aspect(f32::NAN);
    layout.set_aspect(-1.0);
    assert_eq!(layout.params().aspect, 1.6);
    layout.set_radius(0, f32::NAN).expect("radius");
    settle(&mut layout);
    assert!(layout.positions_xy().iter().all(|v| v.is_finite()));
}

#[test]
fn warming_reheats_and_a_new_aspect_replans_the_flow() {
    let mut layout = graph(Mode::Flow, 500, &mock_edges());
    settle(&mut layout);
    let width = |l: &Layout| l.bounds().map(|[a, _, c, _]| c - a).expect("bounds");
    let wide = width(&layout);
    layout.warm(0.2);
    assert!((layout.alpha() - 0.2).abs() < 1.0e-6);
    layout.warm(7.0);
    assert_eq!(layout.alpha(), 1.0);
    settle(&mut layout);
    layout.set_aspect(0.5);
    assert!(layout.alpha() >= 0.3);
    settle(&mut layout);
    assert!(width(&layout) < wide, "a tall stage needs a narrower flow");
}

#[test]
fn sided_bubbles_gather_on_their_side_without_overlapping() {
    let side_of = |id: u32| match id {
        0 => Side::Centre,
        1..=30 => Side::Before,
        31..=55 => Side::After,
        _ => Side::Beside,
    };
    for aspect in [1.6, 0.6] {
        let mut layout = graph(Mode::Bubble, 64, &[]);
        layout.set_aspect(aspect);
        for id in 0..64 {
            layout.set_group(id, side_of(id) as u32).expect("group");
            layout.set_side(id, side_of(id)).expect("side");
        }
        settle(&mut layout);
        let along = if aspect > 1.0 { layout.x() } else { layout.y() };
        let before = along[1..=30].iter().copied().fold(f32::MIN, f32::max);
        let mean =
            |r: std::ops::Range<usize>| along[r.clone()].iter().sum::<f32>() / r.len() as f32;
        assert!(
            mean(1..31) < along[0] - 40.0,
            "senders {} at {aspect}",
            mean(1..31)
        );
        assert!(
            mean(31..56) > along[0] + 40.0,
            "receivers {} at {aspect}",
            mean(31..56)
        );
        assert!(
            before < along[0] + 30.0,
            "a sender strayed to {before} at {aspect}"
        );
        let worst = worst_overlap(&layout, mock_radius);
        assert!(worst <= MAX_OVERLAP, "overlap {worst}");
    }
    let mut layout = graph(Mode::Bubble, 2, &[]);
    assert_eq!(
        layout.set_side(9, Side::After),
        Err(LayoutError::UnknownNode(9))
    );
}

#[test]
#[ignore = "bench: cargo test -p abyss-layout --release -- --ignored --nocapture"]
fn bench_modes_5000_nodes() {
    let edges: Vec<(u32, u32)> = (1..5000)
        .flat_map(|i| [(i / 2, i), (i / 7, i)])
        .filter(|(a, b)| a != b)
        .collect();
    for mode in [Mode::Flow, Mode::Bubble] {
        let mut layout = graph(mode, 5000, &edges);
        let first = std::time::Instant::now();
        layout.step();
        let first = first.elapsed().as_secs_f32() * 1000.0;
        let mut times: Vec<f32> = (0..50)
            .map(|_| {
                let t = std::time::Instant::now();
                layout.step();
                t.elapsed().as_secs_f32() * 1000.0
            })
            .collect();
        times.sort_by(f32::total_cmp);
        eprintln!(
            "BENCH {mode:?} n=5000: first {first:.2} ms, step p50 {:.2} ms",
            times[25]
        );
    }
}

/// Pairs of bubbles sunk into each other by more than half of the smaller radius.
fn piled_pairs(layout: &Layout) -> usize {
    let (x, y) = (layout.x(), layout.y());
    let n = x.len();
    (0..n)
        .flat_map(|i| (i + 1..n).map(move |j| (i, j)))
        .filter(|&(i, j)| {
            let (a, b) = (mock_radius(i as u32), mock_radius(j as u32));
            (x[i] - x[j]).hypot(y[i] - y[j]) < a + b - 0.5 * a.min(b)
        })
        .count()
}

#[test]
fn a_large_map_does_not_pile_up_while_it_settles() {
    let nodes = 3_000;
    let mut layout = graph(Mode::Bubble, nodes, &[]);
    for step in 1..=60 {
        layout.step();
        if step % 20 == 0 {
            let piled = piled_pairs(&layout);
            assert!(piled < nodes as usize / 10, "{piled} at step {step}");
        }
    }
}

#[test]
fn a_held_map_grows_without_moving_what_is_there() {
    let mut layout = graph(Mode::Bubble, 30, &[]);
    for id in 0..30 {
        let side = if id % 2 == 0 {
            Side::Before
        } else {
            Side::After
        };
        layout.set_group(id, side as u32).expect("group");
        layout.set_side(id, side).expect("side");
    }
    settle(&mut layout);
    let before: Vec<(f32, f32)> = (0..30).map(|i| (layout.x()[i], layout.y()[i])).collect();
    layout.hold();
    for id in 30..38 {
        layout.add_node(1.0, Some(0)).expect("node");
        layout.set_radius(id, mock_radius(id)).expect("radius");
        layout.set_group(id, Side::After as u32).expect("group");
        layout.set_side(id, Side::After).expect("side");
    }
    settle(&mut layout);
    let moved: f32 = before
        .iter()
        .enumerate()
        .map(|(i, &(x, y))| (layout.x()[i] - x).hypot(layout.y()[i] - y))
        .sum::<f32>()
        / 30.0;
    assert!(moved < 20.0, "old bubbles moved {moved} on average");
    assert!(
        layout.x()[30..].iter().all(|&x| x > 0.0),
        "newcomers on their side"
    );
    let worst = worst_overlap(&layout, mock_radius);
    assert!(worst <= MAX_OVERLAP, "overlap {worst}");
}

#[test]
fn bubbles_fill_a_stage_of_any_shape() {
    for aspect in [2.6f32, 1.0, 0.5] {
        let mut layout = graph(Mode::Bubble, 40, &[]);
        layout.set_aspect(aspect);
        for id in 0..40 {
            layout.set_group(id, u32::from(id >= 34)).expect("group");
        }
        settle(&mut layout);
        let span = |along: &[f32]| {
            let reach = |sign: f32| {
                (0..40u32)
                    .map(|id| sign * along[id as usize] + mock_radius(id))
                    .fold(f32::MIN, f32::max)
            };
            reach(1.0) + reach(-1.0)
        };
        let shape = span(layout.x()) / span(layout.y());
        assert!(
            (0.75..=1.3).contains(&(shape / aspect)),
            "a stage of {aspect} got a picture of {shape}"
        );
        let worst = worst_overlap(&layout, mock_radius);
        assert!(worst <= MAX_OVERLAP, "overlap {worst}");
    }
}
