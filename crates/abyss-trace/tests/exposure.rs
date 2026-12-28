//! Exposure walk scenarios beyond the orchestrator spec.

mod common;

use abyss_core::api::{
    Exposure, ExposureDirection, ExposureSide, Label, LabelCategory, Outspend, TxDetail,
};
use abyss_core::script::ScriptType;
use abyss_core::{ExplorerError, Txid};
use abyss_trace::exposure::{analyze_exposure, ExposureLabels, ExposureRequest};
use abyss_trace::TraceSource;
use common::{out, Chain, FakeSource, Out};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const ME: &str = "me";

/// Addresses starting `ex` or `sdn` are labelled.
fn labels() -> Arc<impl ExposureLabels> {
    Arc::new(|address: &str| {
        let (name, category) = if address.starts_with("ex") {
            ("Exchange", LabelCategory::Exchange)
        } else if address.starts_with("sdn") {
            ("Sanctioned", LabelCategory::Sanctioned)
        } else {
            return None;
        };
        Some(Label {
            name: name.to_owned(),
            category,
            source: "test".to_owned(),
        })
    })
}

fn request(direction: ExposureDirection, depth: u8, roots: Vec<Txid>) -> ExposureRequest {
    ExposureRequest::new(ME.to_owned(), direction, depth, roots, false, 1)
}

async fn run<S: TraceSource>(source: &Arc<S>, req: ExposureRequest) -> Exposure {
    analyze_exposure(Arc::clone(source), labels(), req)
        .await
        .expect("analysis succeeds")
}

fn incoming(got: &Exposure) -> &ExposureSide {
    got.incoming.as_ref().expect("incoming side")
}

fn outgoing(got: &Exposure) -> &ExposureSide {
    got.outgoing.as_ref().expect("outgoing side")
}

/// A `FakeSource` with rewritten transactions, failing outspend lookups and calls that never return.
struct Rigged {
    inner: FakeSource,
    rewritten: HashMap<Txid, TxDetail>,
    no_outspends: HashSet<Txid>,
    hung_txs: HashSet<Txid>,
    slow_txs: HashMap<Txid, Duration>,
    hung_outspends: HashSet<Txid>,
    /// Transactions whose first lookup only never returns.
    hung_once: Mutex<HashSet<Txid>>,
}

impl Rigged {
    fn new(inner: FakeSource) -> Self {
        Self {
            inner,
            rewritten: HashMap::new(),
            no_outspends: HashSet::new(),
            hung_txs: HashSet::new(),
            slow_txs: HashMap::new(),
            hung_outspends: HashSet::new(),
            hung_once: Mutex::default(),
        }
    }

    async fn rewrite(mut self, txid: Txid, change: impl FnOnce(&mut TxDetail)) -> Self {
        let mut tx = (*self.inner.tx(txid).await.expect("known tx")).clone();
        change(&mut tx);
        self.rewritten.insert(txid, tx);
        self
    }
}

impl TraceSource for Rigged {
    async fn tx(&self, txid: Txid) -> Result<Arc<TxDetail>, ExplorerError> {
        let first_hang = self.hung_once.lock().expect("lock").remove(&txid);
        if first_hang || self.hung_txs.contains(&txid) {
            std::future::pending::<()>().await;
        }
        if let Some(delay) = self.slow_txs.get(&txid) {
            tokio::time::sleep(*delay).await;
        }
        match self.rewritten.get(&txid) {
            Some(tx) => Ok(Arc::new(tx.clone())),
            None => self.inner.tx(txid).await,
        }
    }

    async fn outspends(&self, txid: Txid) -> Result<Arc<[Outspend]>, ExplorerError> {
        if self.hung_outspends.contains(&txid) {
            std::future::pending::<()>().await;
        }
        if self.no_outspends.contains(&txid) {
            return Err(ExplorerError::Upstream("no outspends".into()));
        }
        self.inner.outspends(txid).await
    }
}

#[tokio::test]
async fn a_self_transfer_counts_as_self_on_both_sides() {
    let mut chain = Chain::new();
    let fund = chain.coinbase(&[out(10_000, ME)]);
    let own = chain.spend(&[(fund, 0)], &[out(9_000, ME)]);
    let source = Arc::new(chain.source());
    let got = run(&source, request(ExposureDirection::Both, 3, vec![own])).await;
    assert_eq!(incoming(&got).other.own, 9_000);
    assert_eq!(
        (outgoing(&got).other.own, outgoing(&got).other.fees),
        (9_000, 1_000)
    );
    assert_eq!(source.tx_calls(), 1);
    assert_eq!(source.outspend_calls(), 0, "nothing to follow");
}

#[tokio::test]
async fn a_cycle_ends_at_the_depth_limit() {
    let mut chain = Chain::new();
    let first = chain.spend_with(&[], &[out(100, "p")], &[out(100, "q")]);
    let second = chain.spend(&[(first, 0)], &[out(100, ME)]);
    let source = Rigged::new(chain.source())
        .rewrite(first, |tx| tx.inputs[0].txid = Some(second))
        .await;
    let source = Arc::new(source);
    let got = run(
        &source,
        request(ExposureDirection::Incoming, 200, vec![second]),
    )
    .await;
    assert_eq!(incoming(&got).other.frontier, 100);
    assert_eq!((got.nodes, got.complete), (2, true));
}

#[tokio::test]
async fn paths_that_meet_again_add_up_and_fetch_once() {
    let mut chain = Chain::new();
    let cb = chain.coinbase(&[out(100, "sdn")]);
    let fork = chain.spend(&[(cb, 0)], &[out(60, "a"), out(40, "b")]);
    let left = chain.spend(&[(fork, 0)], &[out(60, "c")]);
    let right = chain.spend(&[(fork, 1)], &[out(40, "d")]);
    let root = chain.spend(&[(left, 0), (right, 0)], &[out(100, ME)]);
    let source = Arc::new(chain.source());
    let got = run(&source, request(ExposureDirection::Incoming, 4, vec![root])).await;
    let entity = &incoming(&got).entities[0];
    assert_eq!((entity.indirect, entity.hops), (100, 3));
    assert_eq!(entity.path.first(), Some(&root));
    assert_eq!(entity.path.last(), Some(&fork));
    assert_eq!(source.tx_calls(), 4);
}

#[tokio::test]
async fn a_start_reached_again_from_another_start_keeps_its_direct_path() {
    let mut chain = Chain::new();
    let fund = chain.coinbase(&[out(1_000, "sdn")]);
    let early = chain.spend(&[(fund, 0)], &[out(500, ME), out(500, "mid")]);
    let late = chain.spend(&[(early, 1)], &[out(500, ME)]);
    let source = Arc::new(chain.source());
    let got = run(
        &source,
        request(ExposureDirection::Incoming, 3, vec![late, early]),
    )
    .await;
    let entity = &incoming(&got).entities[0];
    assert_eq!((entity.hops, entity.path.clone()), (1, vec![early]));
    assert_eq!((entity.direct, entity.indirect), (500, 500));
}

#[tokio::test]
async fn a_coinjoin_in_mid_path_stops_the_walk_there() {
    let mut chain = Chain::new();
    let parts = [out(20_000, "sdn"), out(20_000, "b"), out(20_000, "c")];
    let mixed = [out(20_000, "x"), out(20_000, "y"), out(20_000, "z")];
    let join = chain.spend_with(&[], &parts, &mixed);
    let root = chain.spend(&[(join, 0)], &[out(20_000, ME)]);
    let source = Arc::new(chain.source());
    let got = run(&source, request(ExposureDirection::Incoming, 4, vec![root])).await;
    assert_eq!(incoming(&got).other.coinjoin, 20_000);
    assert!(incoming(&got).entities.is_empty());
}

#[tokio::test]
async fn an_exchange_like_spender_stops_the_outgoing_walk() {
    let mut chain = Chain::new();
    let fund = chain.coinbase(&[out(101_000, ME)]);
    let pay = chain.spend(&[(fund, 0)], &[out(101_000, "a")]);
    let many: Vec<Out> = (0..101).map(|_| out(1_000, "ex")).collect();
    chain.spend(&[(pay, 0)], &many);
    let source = Arc::new(chain.source());
    let got = run(&source, request(ExposureDirection::Outgoing, 4, vec![pay])).await;
    assert_eq!(outgoing(&got).other.exchange_like, 101_000);
    assert!(outgoing(&got).entities.is_empty());
}

#[tokio::test]
async fn every_sat_lands_in_exactly_one_part() {
    let mut chain = Chain::new();
    let fund = chain.coinbase(&[out(1_000, ME)]);
    let outs = [
        out(400, "ex"),
        out(300, "idle"),
        out(100, ME),
        out(150, "fwd"),
    ];
    let pay = chain.spend(&[(fund, 0)], &outs);
    chain.spend(&[(pay, 3)], &[out(150, "sdn")]);
    let source = Arc::new(chain.source());
    let got = run(&source, request(ExposureDirection::Outgoing, 3, vec![pay])).await;
    let side = outgoing(&got);
    let categories: Vec<(u64, u64)> = side
        .categories
        .iter()
        .map(|c| (c.direct, c.indirect))
        .collect();
    assert_eq!(categories, [(0, 150), (400, 0)]);
    assert_eq!(
        (side.other.unspent, side.other.own, side.other.fees),
        (300, 100, 50)
    );
    assert_eq!((side.total, side.accounted()), (1_000, 1_000));
}

#[tokio::test]
async fn unknown_input_values_are_errors_in_both_directions() {
    let mut chain = Chain::new();
    let root = chain.spend_with(&[], &[out(600, ME), out(400, "a")], &[out(900, ME)]);
    let source = Rigged::new(chain.source())
        .rewrite(root, |tx| tx.inputs[1].value = None)
        .await;
    let got = run(
        &Arc::new(source),
        request(ExposureDirection::Both, 3, vec![root]),
    )
    .await;
    assert_eq!(incoming(&got).other.errors, 900);
    assert_eq!(outgoing(&got).other.errors, 600);
}

#[tokio::test]
async fn a_failed_outspends_lookup_is_an_error_not_unspent() {
    let mut chain = Chain::new();
    let fund = chain.coinbase(&[out(1_000, ME)]);
    let pay = chain.spend(&[(fund, 0)], &[out(1_000, "a")]);
    let mut source = Rigged::new(chain.source());
    source.no_outspends.insert(pay);
    let got = run(
        &Arc::new(source),
        request(ExposureDirection::Outgoing, 3, vec![pay]),
    )
    .await;
    assert_eq!(
        (outgoing(&got).other.errors, outgoing(&got).other.unspent),
        (1_000, 0)
    );
    assert!(got.complete, "a failure is not a cut");
}

#[tokio::test]
async fn a_failed_root_names_its_txid_and_keeps_the_error_kind() {
    let mut chain = Chain::new();
    let root = chain.coinbase(&[out(1, ME)]);
    let source = Arc::new(chain.source().fail_on(root));
    let result = analyze_exposure(
        source,
        labels(),
        request(ExposureDirection::Both, 3, vec![root]),
    )
    .await;
    let Err(ExplorerError::Upstream(message)) = result else {
        panic!("want an upstream error, got {result:?}");
    };
    assert!(message.contains(&root.to_string()), "{message}");
}

#[tokio::test]
async fn a_failed_lookup_is_not_retried_by_the_other_direction() {
    let mut chain = Chain::new();
    let previous = chain.coinbase(&[out(1_000, "a")]);
    let back = chain.spend(&[(previous, 0)], &[out(1_000, ME)]);
    let fund = chain.coinbase(&[out(1_000, ME)]);
    let pay = chain.spend(&[(fund, 0)], &[out(1_000, "b")]);
    let spender = chain.spend(&[(pay, 0)], &[out(1_000, "c")]);
    let source = Arc::new(chain.source().fail_on(previous).fail_on(spender));
    let got = run(
        &source,
        request(ExposureDirection::Both, 3, vec![back, pay, back]),
    )
    .await;
    assert_eq!((got.txs, source.tx_calls()), (2, 4));
    assert_eq!(incoming(&got).other.errors, 1_000);
    assert_eq!(outgoing(&got).other.errors, 1_000);
}

#[tokio::test]
async fn the_node_cap_fetches_exactly_that_many() {
    let mut chain = Chain::new();
    let parents: Vec<(Txid, u32)> = (0..5)
        .map(|_| (chain.coinbase(&[out(100, "a")]), 0))
        .collect();
    let mids: Vec<(Txid, u32)> = parents
        .iter()
        .map(|&p| (chain.spend(&[p], &[out(100, "b")]), 0))
        .collect();
    let root = chain.spend(&mids, &[out(500, ME)]);
    let source = Arc::new(chain.source());
    let mut req = request(ExposureDirection::Incoming, 4, vec![root]);
    req.max_nodes = 4;
    let got = run(&source, req).await;
    assert_eq!((got.nodes, source.tx_calls(), got.complete), (4, 4, false));
    assert_eq!(incoming(&got).other.frontier, 500);
}

#[tokio::test(start_paused = true)]
async fn no_fetch_starts_after_the_budget_even_within_one_layer() {
    let mut chain = Chain::new();
    let parents: Vec<(Txid, u32)> = (0..40)
        .map(|_| (chain.coinbase(&[out(100, "a")]), 0))
        .collect();
    let root = chain.spend(&parents, &[out(4_000, ME)]);
    let source = Arc::new(chain.source().with_delay(Duration::from_secs(1)));
    let mut req = request(ExposureDirection::Incoming, 3, vec![root]);
    req.time_budget = Duration::from_millis(2_500);
    let got = run(&source, req).await;
    assert_eq!((source.tx_calls(), got.complete), (9, false));
    assert_eq!(got.elapsed_ms, 2_500);
    let other = incoming(&got).other;
    assert_eq!((other.coinbase, other.frontier), (400, 3_600));
}

#[tokio::test]
async fn zero_concurrency_and_no_roots_still_finish() {
    let source = Arc::new(Chain::new().source());
    let mut req = request(ExposureDirection::Both, 3, Vec::new());
    req.concurrency = 0;
    let got = run(&source, req).await;
    assert_eq!((got.txs, got.nodes, got.complete), (0, 0, true));
    assert_eq!(incoming(&got), &ExposureSide::default());
}

#[tokio::test]
async fn the_analysis_can_be_spawned() {
    let mut chain = Chain::new();
    let root = chain.coinbase(&[out(1_000, ME)]);
    let source = Arc::new(chain.source());
    let req = request(ExposureDirection::Both, 3, vec![root]);
    let got = tokio::spawn(analyze_exposure(source, labels(), req)).await;
    let got = got.expect("task").expect("analysis");
    assert_eq!(incoming(&got).other.coinbase, 1_000);
}

/// A four-level funding tree of 2 041 transactions, plus one labelled input on the root.
fn funding_tree() -> (Chain, Txid) {
    let mut chain = Chain::new();
    let mut branches = Vec::new();
    for branch in 0..12 {
        let mut mids = Vec::new();
        for twig in 0..13 {
            let leaves: Vec<(Txid, u32)> = (0..12)
                .map(|leaf| {
                    let address = format!("leaf-{branch}-{twig}-{leaf}");
                    (chain.coinbase(&[out(1_000, &address)]), 0)
                })
                .collect();
            let address = format!("mid-{branch}-{twig}");
            mids.push((chain.spend(&leaves, &[out(12_000, &address)]), 0));
        }
        let address = format!("branch-{branch}");
        branches.push((chain.spend(&mids, &[out(156_000, &address)]), 0));
    }
    let root = chain.spend_with(&branches, &[out(1_000, "ex")], &[out(1_873_000, ME)]);
    (chain, root)
}

#[tokio::test]
async fn walks_two_thousand_transactions_quickly() {
    let (chain, root) = funding_tree();
    let source = Arc::new(chain.source());
    let started = std::time::Instant::now();
    let got = run(&source, request(ExposureDirection::Incoming, 4, vec![root])).await;
    let elapsed = started.elapsed();
    eprintln!("exposure perf: {} nodes in {elapsed:?}", got.nodes);
    assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
    assert_eq!(
        (got.nodes, got.complete),
        (1 + 12 + 12 * 13 + 12 * 13 * 12, true)
    );
    let side = incoming(&got);
    assert_eq!((side.entities[0].direct, side.other.frontier), (1_000, 0));
    assert_eq!(side.other.coinbase, 1_872_000);
}

/// One incoming start funded by `width` two-transaction histories, and one outgoing start whose
/// funds move `hops` times before reaching an exchange.
fn two_sided(width: usize, hops: usize) -> (Chain, Txid, Txid, Txid) {
    let mut chain = Chain::new();
    let mids: Vec<(Txid, u32)> = (0..width)
        .map(|_| {
            let coin = chain.coinbase(&[out(100, "a")]);
            (chain.spend(&[(coin, 0)], &[out(100, "b")]), 0)
        })
        .collect();
    let received = chain.spend(&mids, &[out(100 * width as u64, ME)]);
    let parent = mids[0].0;
    let fund = chain.coinbase(&[out(1_000, ME)]);
    let sent = chain.spend(&[(fund, 0)], &[out(1_000, "c")]);
    let mut previous = sent;
    for _ in 1..hops {
        previous = chain.spend(&[(previous, 0)], &[out(1_000, "d")]);
    }
    chain.spend(&[(previous, 0)], &[out(1_000, "ex")]);
    (chain, received, sent, parent)
}

#[tokio::test]
async fn a_wide_incoming_side_leaves_outgoing_its_share_of_the_node_cap() {
    let (chain, received, sent, _) = two_sided(20, 3);
    let source = Arc::new(chain.source());
    let mut req = request(ExposureDirection::Both, 4, vec![received, sent]);
    req.max_nodes = 8;
    let got = run(&source, req).await;
    assert_eq!((got.nodes, source.tx_calls(), got.complete), (8, 8, false));
    assert_eq!(incoming(&got).other.frontier, 2_000);
    let side = outgoing(&got);
    assert_eq!((side.other.frontier, side.entities[0].indirect), (0, 1_000));
}

#[tokio::test]
async fn outgoing_gets_the_nodes_incoming_did_not_use() {
    let (chain, received, sent, _) = two_sided(1, 4);
    let source = Arc::new(chain.source());
    let mut req = request(ExposureDirection::Both, 5, vec![received, sent]);
    req.max_nodes = 8;
    let got = run(&source, req).await;
    assert_eq!((got.nodes, got.complete), (8, true));
    assert_eq!(outgoing(&got).entities[0].indirect, 1_000);
}

/// Longer than any budget below: a run that outlasts it is stuck on a source call.
const STUCK: Duration = Duration::from_secs(600);

async fn run_bounded(source: Rigged, req: ExposureRequest) -> Result<Exposure, ExplorerError> {
    let analysis = analyze_exposure(Arc::new(source), labels(), req);
    tokio::time::timeout(STUCK, analysis)
        .await
        .expect("the analysis ends at its deadline")
}

#[tokio::test(start_paused = true)]
async fn a_lookup_still_running_at_the_deadline_is_frontier() {
    let mut chain = Chain::new();
    let slow = chain.coinbase(&[out(600, "a")]);
    let quick = chain.coinbase(&[out(400, "b")]);
    let root = chain.spend(&[(slow, 0), (quick, 0)], &[out(1_000, ME)]);
    let mut source = Rigged::new(chain.source());
    source.hung_txs.insert(slow);
    let req = request(ExposureDirection::Incoming, 3, vec![root]);
    let got = run_bounded(source, req).await.expect("analysis");
    let other = incoming(&got).other;
    assert_eq!(
        (other.frontier, other.coinbase, other.errors),
        (600, 400, 0)
    );
    assert_eq!(
        (got.elapsed_ms, got.complete, got.nodes),
        (30_000, false, 3)
    );
}

#[tokio::test(start_paused = true)]
async fn an_outspends_lookup_still_running_at_the_deadline_is_frontier() {
    let mut chain = Chain::new();
    let fund = chain.coinbase(&[out(1_000, ME)]);
    let pay = chain.spend(&[(fund, 0)], &[out(700, "a"), out(300, "ex")]);
    let mut source = Rigged::new(chain.source());
    source.hung_outspends.insert(pay);
    let req = request(ExposureDirection::Outgoing, 3, vec![pay]);
    let got = run_bounded(source, req).await.expect("analysis");
    let side = outgoing(&got);
    assert_eq!((side.other.frontier, side.other.errors), (700, 0));
    assert_eq!((side.entities[0].direct, got.complete), (300, false));
    assert_eq!(got.elapsed_ms, 30_000);
}

#[tokio::test(start_paused = true)]
async fn a_hung_incoming_lookup_leaves_outgoing_half_the_time() {
    let (chain, received, sent, hung) = two_sided(1, 3);
    let mut source = Rigged::new(chain.source());
    source.hung_txs.insert(hung);
    let req = request(ExposureDirection::Both, 4, vec![received, sent]);
    let got = run_bounded(source, req).await.expect("analysis");
    assert_eq!(incoming(&got).other.frontier, 100);
    assert_eq!(outgoing(&got).entities[0].indirect, 1_000);
    assert_eq!((got.elapsed_ms, got.complete), (15_000, false));
}

/// Both starting transactions of `two_sided` take 60 % of the default budget to arrive.
fn slow_roots(chain: Chain, roots: [Txid; 2]) -> Rigged {
    let mut source = Rigged::new(chain.source());
    let delay = Duration::from_secs(18);
    source.slow_txs = roots.into_iter().map(|t| (t, delay)).collect();
    source
}

#[tokio::test(start_paused = true)]
async fn incoming_still_follows_transactions_after_slow_roots() {
    let (chain, received, sent, _) = two_sided(1, 3);
    let source = slow_roots(chain, [received, sent]);
    let req = request(ExposureDirection::Both, 4, vec![received, sent]);
    let got = run_bounded(source, req).await.expect("analysis");
    let side = incoming(&got);
    assert_eq!((side.other.coinbase, side.other.frontier), (100, 0));
    assert_eq!(outgoing(&got).entities[0].indirect, 1_000);
    assert_eq!((got.elapsed_ms, got.complete), (18_000, true));
}

#[tokio::test(start_paused = true)]
async fn incoming_gets_half_of_the_time_the_roots_left() {
    let (chain, received, sent, hung) = two_sided(1, 3);
    let mut source = slow_roots(chain, [received, sent]);
    source.hung_txs.insert(hung);
    let req = request(ExposureDirection::Both, 4, vec![received, sent]);
    let got = run_bounded(source, req).await.expect("analysis");
    assert_eq!(incoming(&got).other.frontier, 100);
    assert_eq!(outgoing(&got).entities[0].indirect, 1_000);
    assert_eq!((got.elapsed_ms, got.complete), (24_000, false));
}

#[tokio::test(start_paused = true)]
async fn a_root_that_never_answers_times_out_naming_its_txid() {
    let mut chain = Chain::new();
    let root = chain.coinbase(&[out(1, ME)]);
    let mut source = Rigged::new(chain.source());
    source.hung_txs.insert(root);
    let result = run_bounded(source, request(ExposureDirection::Both, 3, vec![root])).await;
    let Err(ExplorerError::Timeout(message)) = result else {
        panic!("want a timeout, got {result:?}");
    };
    assert!(message.contains(&root.to_string()), "{message}");
}

#[tokio::test(start_paused = true)]
async fn a_lookup_incoming_abandoned_is_asked_again_by_outgoing_at_no_extra_node() {
    let mut chain = Chain::new();
    let fund = chain.coinbase(&[out(1_000, ME)]);
    let sent = chain.spend(&[(fund, 0)], &[out(600, "a"), out(400, "c")]);
    let shared = chain.spend(&[(sent, 0)], &[out(600, "b")]);
    chain.spend(&[(sent, 1)], &[out(400, "ex")]);
    let back = chain.spend(&[(shared, 0)], &[out(600, ME)]);
    let mut source = Rigged::new(chain.source());
    source.hung_once = Mutex::new(HashSet::from([shared]));
    let mut req = request(ExposureDirection::Both, 4, vec![back, sent]);
    req.max_nodes = 4;
    let got = run_bounded(source, req).await.expect("analysis");
    assert_eq!(incoming(&got).other.frontier, 600);
    let side = outgoing(&got);
    assert_eq!((side.other.own, side.entities[0].indirect), (600, 400));
    assert_eq!((got.nodes, got.elapsed_ms), (4, 15_000));
}

#[tokio::test]
async fn burned_value_is_its_own_part_not_unspent() {
    let mut chain = Chain::new();
    let fund = chain.coinbase(&[out(1_000, ME)]);
    let outs = [out(700, "").kind(ScriptType::OpReturn), out(300, "idle")];
    let burn = chain.spend(&[(fund, 0)], &outs);
    let source = Arc::new(chain.source());
    let got = run(&source, request(ExposureDirection::Outgoing, 3, vec![burn])).await;
    let side = outgoing(&got);
    assert_eq!((side.other.burned, side.other.unspent), (700, 300));
    assert_eq!((side.total, side.accounted()), (1_000, 1_000));
}
