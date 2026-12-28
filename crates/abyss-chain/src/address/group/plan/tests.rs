use super::*;
use abyss_core::Txid;
use bitcoin::hashes::Hash;
use proptest::prelude::*;
use std::collections::BTreeSet;

/// One output of the made-up chain and where it was spent.
#[derive(Debug, Clone)]
struct Out {
    member: usize,
    funded: u32,
    spent: Option<u32>,
    /// Heights the index names for it although they do not spend it.
    collisions: Vec<u32>,
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    Fresh,
    Near { since: u32 },
    Far { since: u32 },
}

#[derive(Debug, Clone)]
struct World {
    tip: u32,
    kinds: Vec<Kind>,
    outs: Vec<Out>,
}

fn outpoint(index: usize) -> OutPoint {
    let mut bytes = [0; 32];
    bytes[..8].copy_from_slice(&(index as u64).to_le_bytes());
    OutPoint {
        txid: Txid::from_byte_array(bytes),
        vout: 0,
    }
}

fn index_of(outpoint: &OutPoint) -> usize {
    let bytes = outpoint.txid.to_byte_array();
    u64::from_le_bytes(bytes[..8].try_into().unwrap()) as usize
}

impl World {
    fn since(&self, member: usize) -> Option<u32> {
        match self.kinds[member] {
            Kind::Fresh => None,
            Kind::Near { since } | Kind::Far { since } => Some(since),
        }
    }

    /// Whether the member's stored record already holds this output.
    fn recorded(&self, out: &Out) -> bool {
        self.since(out.member).is_some_and(|s| out.funded <= s)
    }

    fn unspent_in_record(&self, out: &Out) -> bool {
        let since = self.since(out.member);
        self.recorded(out) && out.spent.is_none_or(|h| Some(h) > since)
    }

    fn member(&self, index: usize) -> Member {
        let own = || {
            self.outs
                .iter()
                .enumerate()
                .filter(move |(_, o)| o.member == index)
        };
        let unspent = own()
            .filter(|(_, o)| self.unspent_in_record(o))
            .map(|(i, o)| (outpoint(i), o.funded))
            .collect();
        let funding = own()
            .filter(|(_, o)| !self.recorded(o))
            .map(|(_, o)| o.funded)
            .collect();
        Member {
            since: self.since(index),
            funding,
            near: matches!(self.kinds[index], Kind::Near { .. }),
            unspent,
        }
    }

    fn members(&self) -> Vec<Member> {
        (0..self.kinds.len()).map(|m| self.member(m)).collect()
    }
}

/// What driving a plan over a world did.
#[derive(Debug, Default)]
struct Ran {
    visits: Vec<u32>,
    probes: Vec<usize>,
    funded: BTreeSet<usize>,
    spent: BTreeSet<usize>,
    settled: BTreeSet<usize>,
    /// How many blocks had been visited when each member settled.
    settled_after: Vec<(usize, usize)>,
}

fn visit(world: &World, plan: &mut Plan, ran: &mut Ran, heights: &[u32]) {
    assert!(heights.len() <= VISIT_HEIGHTS && heights.windows(2).all(|w| w[0] < w[1]));
    let (mut funded, mut spent) = (Vec::new(), Vec::new());
    let mut open: BTreeSet<usize> = plan.open_outpoints().map(index_of).collect();
    for &height in heights {
        check_order(world, ran, height);
        ran.visits.push(height);
        for (i, out) in world.outs.iter().enumerate() {
            let new = out.funded == height && !world.recorded(out);
            if new && !plan.is_settled(out.member) && ran.funded.insert(i) {
                funded.push((out.member, outpoint(i), height));
                open.insert(i);
            }
        }
        for (i, out) in world.outs.iter().enumerate() {
            if out.spent == Some(height) && open.remove(&i) {
                ran.spent.insert(i);
                spent.push(outpoint(i));
            }
        }
    }
    plan.visited(&funded, &spent);
}

/// A block is read once, and only after every funding height below it.
fn check_order(world: &World, ran: &Ran, height: u32) {
    assert!(!ran.visits.contains(&height), "block {height} read twice");
    for member in world.members().iter().filter(|m| !m.near) {
        for funding in member.funding.iter().filter(|h| **h < height) {
            assert!(
                ran.visits.contains(funding),
                "{height} read before {funding}"
            );
        }
    }
}

fn probe(world: &World, plan: &mut Plan, ran: &mut Ran, outpoints: &[OutPoint]) {
    let mut answers = Vec::new();
    for op in outpoints {
        let i = index_of(op);
        assert!(!ran.probes.contains(&i), "output probed twice");
        ran.probes.push(i);
        let out = &world.outs[i];
        let heights = out
            .spent
            .into_iter()
            .chain(out.collisions.clone())
            .collect();
        answers.push((*op, heights));
    }
    plan.probed(&answers);
}

/// A settled member's history is whole up to the tip.
fn check_settled(world: &World, ran: &Ran, member: usize) {
    for (i, out) in world.outs.iter().enumerate() {
        if out.member != member {
            continue;
        }
        assert!(
            world.recorded(out) || ran.funded.contains(&i),
            "missing {out:?}"
        );
        let already = world.recorded(out) && !world.unspent_in_record(out);
        if out.spent.is_some() && !already {
            assert!(ran.spent.contains(&i), "spend missing: {out:?} {world:?}");
        }
    }
}

fn run(world: &World) -> Ran {
    let mut plan = Plan::new(world.tip, &world.members());
    let mut ran = Ran::default();
    loop {
        match plan.next() {
            Step::Visit(heights) => visit(world, &mut plan, &mut ran, &heights),
            Step::Probe(outpoints) => probe(world, &mut plan, &mut ran, &outpoints),
            Step::Settled(members) => {
                for member in members {
                    assert!(ran.settled.insert(member), "settled twice");
                    ran.settled_after.push((member, ran.visits.len()));
                    check_settled(world, &ran, member);
                }
            }
            Step::Done => break,
        }
    }
    assert_eq!(ran.settled.len(), world.kinds.len(), "everybody settles");
    ran
}

fn out(member: usize, funded: u32, spent: Option<u32>) -> Out {
    Out {
        member,
        funded,
        spent,
        collisions: Vec::new(),
    }
}

fn world(tip: u32, kinds: &[Kind], outs: Vec<Out>) -> World {
    World {
        tip,
        kinds: kinds.to_vec(),
        outs,
    }
}

#[test]
fn shared_blocks_are_read_once_and_in_order() {
    let outs = vec![
        out(0, 10, None),
        out(1, 10, None),
        out(1, 5, None),
        out(2, 7, None),
    ];
    let ran = run(&world(100, &[Kind::Fresh; 3], outs));
    assert_eq!(ran.visits, [5, 7, 10]);
    assert_eq!(ran.probes.len(), 4);
}

#[test]
fn a_spend_in_a_block_that_is_read_anyway_needs_no_probe() {
    // Change back into the wallet: member 0's output is spent where member 1 is funded, and
    // one output is spent in the block that funds it.
    let outs = vec![out(0, 10, Some(20)), out(1, 20, Some(20))];
    let ran = run(&world(100, &[Kind::Fresh; 2], outs));
    assert_eq!(ran.visits, [10, 20]);
    assert!(ran.probes.is_empty());
}

#[test]
fn a_spend_in_a_block_without_funding_is_probed_and_read() {
    let outs = vec![out(0, 10, Some(30)), out(0, 20, None)];
    let ran = run(&world(100, &[Kind::Fresh], outs));
    assert_eq!(ran.visits, [10, 20, 30]);
    assert_eq!(ran.probes.len(), 2);
}

#[test]
fn a_candidate_at_a_height_already_read_is_dropped() {
    let mut outs = vec![out(0, 10, None), out(1, 40, None)];
    outs[1].collisions = vec![10, 40, 7, 200];
    let ran = run(&world(100, &[Kind::Fresh; 2], outs));
    assert_eq!(ran.visits, [10, 40], "7 and 200 cannot spend it");
}

#[test]
fn a_recently_complete_record_reads_the_gap_and_probes_nothing() {
    let outs = vec![out(0, 50, Some(99)), out(0, 98, None)];
    let ran = run(&world(100, &[Kind::Near { since: 97 }], outs));
    assert_eq!(ran.visits, [98, 99, 100]);
    assert!(ran.probes.is_empty());
    assert_eq!(ran.spent.len(), 1);
}

#[test]
fn a_record_at_the_tip_settles_without_reading() {
    let ran = run(&world(
        100,
        &[Kind::Near { since: 100 }],
        vec![out(0, 5, None)],
    ));
    assert!(ran.visits.is_empty() && ran.probes.is_empty());
}

#[test]
fn an_old_record_probes_its_known_unspent_outputs_above_its_height() {
    let mut outs = vec![out(0, 5, Some(80)), out(0, 6, Some(20)), out(0, 70, None)];
    outs[0].collisions = vec![30];
    let ran = run(&world(100, &[Kind::Far { since: 40 }], outs));
    assert_eq!(ran.visits, [70, 80], "30 is below the record's height");
    assert_eq!(ran.probes.len(), 2, "the spent one is not asked about");
}

#[test]
fn a_member_done_early_settles_before_the_scan_ends() {
    let mut outs = vec![out(0, 1, None)];
    outs.extend((0..200).map(|i| out(1, 10 + i, None)));
    let ran = run(&world(1_000, &[Kind::Fresh; 2], outs));
    let after = |m: usize| ran.settled_after.iter().find(|s| s.0 == m).unwrap().1;
    assert!(after(0) <= PROBE_EVERY + VISIT_HEIGHTS, "{}", after(0));
    assert_eq!(after(1), 201);
}

/// A spend the index names far ahead, found by a probe on the way, must wait its turn: it
/// may hold spends of outputs that are funded in between.
#[test]
fn a_candidate_ahead_of_the_position_is_read_in_order() {
    let mut outs = vec![out(0, 1, Some(500))];
    outs.extend((0..100).map(|i| out(1, 10 + i, None)));
    outs.push(out(1, 300, Some(500)));
    let ran = run(&world(1_000, &[Kind::Fresh; 2], outs));
    assert!(
        ran.visits.windows(2).all(|w| w[0] < w[1]),
        "{:?}",
        ran.visits
    );
}

#[test]
fn a_member_without_anything_settles_at_once() {
    let ran = run(&world(100, &[Kind::Fresh], Vec::new()));
    assert!(ran.visits.is_empty());
}

fn kind() -> impl Strategy<Value = Kind> {
    prop_oneof![
        Just(Kind::Fresh),
        (276u32..=300).prop_map(|since| Kind::Near { since }),
        (0u32..276).prop_map(|since| Kind::Far { since }),
    ]
}

fn any_out(members: usize) -> impl Strategy<Value = Out> {
    let spend = proptest::option::of(0u32..120);
    let collisions = proptest::collection::vec(0u32..330, 0..3);
    (0..members, 1u32..=300, spend, collisions).prop_map(|(member, funded, after, collisions)| {
        let spent = after.map(|a| funded + a).filter(|h| *h <= 300);
        Out {
            member,
            funded,
            spent,
            collisions,
        }
    })
}

fn any_world() -> impl Strategy<Value = World> {
    proptest::collection::vec(kind(), 1..6).prop_flat_map(|kinds| {
        let outs = proptest::collection::vec(any_out(kinds.len()), 0..150);
        outs.prop_map(move |outs| World {
            tip: 300,
            kinds: kinds.clone(),
            outs,
        })
    })
}

proptest! {
    #[test]
    fn every_history_is_whole_and_no_block_is_read_twice(world in any_world()) {
        let ran = run(&world);
        let distinct: BTreeSet<u32> = ran.visits.iter().copied().collect();
        prop_assert_eq!(distinct.len(), ran.visits.len());
    }
}
