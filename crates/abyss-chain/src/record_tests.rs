use crate::history::History;
use crate::mempool::MempoolEntry;
use crate::mempool_feed::now_secs;
use crate::testing::{test_config, Harness, World};
use abyss_core::api::HistoryRange;
use abyss_core::explorer::Explorer;
use abyss_core::hash::Txid;
use bitcoin::hashes::Hash;

fn entry(n: u8, fee: u64, vsize: u32) -> MempoolEntry {
    MempoolEntry {
        txid: Txid::from_byte_array([n; 32]),
        fee,
        vsize,
        weight: vsize * 4,
        time: 1,
        value_out: 0,
        parents: Default::default(),
        spends: Default::default(),
        scripts: Default::default(),
        outputs: Box::default(),
        rbf: false,
    }
}

fn minute_start() -> u32 {
    let now = now_secs();
    now - now % 60 - 120
}

#[tokio::test]
async fn a_bootstrapping_pool_is_not_recorded() {
    let h = Harness::start(World::synthetic(3), test_config());
    let at = minute_start();
    h.core().mempool.insert(entry(1, 1_000, 100));
    h.core().record_mempool(at).await;
    h.core().record_mempool(at + 60).await;
    let history = h
        .core()
        .history
        .lock()
        .render(HistoryRange::Hours24, at + 3_600);
    assert!(history.points.is_empty());
    assert!(h.store.mempool_minutes(0).expect("read").is_empty());
}

#[tokio::test]
async fn a_loaded_pool_is_recorded_persisted_and_restored() {
    let h = Harness::start(World::synthetic(3), test_config());
    let core = h.core();
    core.mempool.bootstrap(vec![
        entry(1, 1_000, 100),
        entry(2, 50, 100),
        entry(3, 90_000, 300),
    ]);
    let at = now_secs() - now_secs() % 60;
    core.record_mempool(at).await;
    core.record_mempool(at + 60).await;
    let minutes = h.store.mempool_minutes(0).expect("read");
    assert_eq!(minutes.iter().map(|m| m.0).collect::<Vec<_>>(), [at]);
    let point = core
        .history
        .lock()
        .render(HistoryRange::Hours24, at + 60)
        .points[0];
    assert_eq!((point.1, point.2, point.3, point.4), (3, 500, 91_050, 0.5));
    assert_eq!((point.8[3], point.8[8], point.8[14]), (100, 100, 300));
    *core.history.lock() = History::default();
    core.restore_history(at + 70).await;
    let restored = core.history.lock().render(HistoryRange::Hours24, at + 120);
    assert_eq!(restored.points, [point]);
}

#[tokio::test]
async fn a_pool_that_lost_the_node_is_not_recorded() {
    let h = Harness::start(World::synthetic(3), test_config());
    let core = h.core();
    core.mempool.bootstrap(vec![entry(1, 1_000, 100)]);
    let at = now_secs() + 3_600;
    core.record_mempool(at).await;
    let history = core.history.lock().render(HistoryRange::Hours2, at + 60);
    assert!(history.points.is_empty());
}

#[tokio::test]
async fn the_explorer_serves_the_history_of_any_range() {
    let h = Harness::start(World::synthetic(3), test_config());
    for range in HistoryRange::ALL {
        let answer = h.chain.mempool_history(range).await.expect("history").value;
        assert_eq!((answer.range, answer.step), (range, range.step()));
        assert_eq!(answer.bands.len(), 14);
    }
}
