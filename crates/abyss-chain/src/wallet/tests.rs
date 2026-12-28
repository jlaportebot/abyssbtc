//! The wallet query over the fake world.

use crate::engine_tests::eventually;
use crate::testing::{pay, script, test_config, Harness, World};
use abyss_core::api::{BalancePoint, Wallet};
use abyss_core::explorer::Explorer;
use abyss_core::wallet::key::{Chain, WalletKey, WalletScript};
use abyss_core::wallet::query::{ScriptFrom, WalletQuery};
use abyss_core::{ExplorerError, OutPoint, Txid};
use bitcoin::hashes::Hash;
use bitcoin::{base58, ScriptBuf, Transaction};
use parking_lot::Mutex;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

/// The account key of the BIP84 test vector (the `zpub` of `m/84'/0'/0'`).
const ZPUB: &str = "zpub6rFR7y4Q2AijBEqTUquhVz398htDFrtymD9xYYfG1m4wAcvPhXNfE3EfH1r1ADqtfSdVCToUG868RvUUkgDKf31mGDtKsAYz2oz2AGutZYs";
/// Version bytes of an `xpub`.
const XPUB_VERSION: [u8; 4] = [0x04, 0x88, 0xb2, 0x1e];
/// Heights of [`wallet_world`] that pay or spend the wallet.
const BUSY_HEIGHTS: usize = 4;
/// The same heights counted once per address they concern.
const HEIGHTS_SUMMED: u32 = 8;
/// Addresses looked at for [`wallet_world`] at the default gap: 25 receive, 21 change.
const LOOKED_AT: usize = 46;
const USED: usize = 4;
const GAP: u32 = 20;

fn key() -> WalletKey {
    WalletKey::parse(ZPUB).expect("key")
}

/// The same key as an `xpub`, which says nothing about the script type.
fn xpub() -> String {
    let mut bytes = base58::decode_check(ZPUB).expect("base58");
    bytes[..XPUB_VERSION.len()].copy_from_slice(&XPUB_VERSION);
    base58::encode_check(&bytes)
}

fn paid_to(script: WalletScript, chain: Chain, index: u32) -> ScriptBuf {
    let chain_key = key().chain_key(chain).expect("chain");
    chain_key.script_pubkey(script, index).expect("script")
}

fn receive(index: u32) -> ScriptBuf {
    paid_to(WalletScript::P2wpkh, Chain::Receive, index)
}

fn change(index: u32) -> ScriptBuf {
    paid_to(WalletScript::P2wpkh, Chain::Change, index)
}

fn coin(n: u32) -> OutPoint {
    let mut txid = [0x77; 32];
    txid[..4].copy_from_slice(&n.to_le_bytes());
    OutPoint {
        txid: Txid::from_byte_array(txid),
        vout: 0,
    }
}

fn out(tx: &Transaction, vout: u32) -> OutPoint {
    OutPoint {
        txid: tx.compute_txid(),
        vout,
    }
}

/// Heights 5 to 9: two addresses paid at once, a payment with change, an address used again
/// and a transfer inside the wallet. Three empty blocks follow.
fn wallet_world() -> Arc<World> {
    let world = World::synthetic(5);
    let a = pay(&[coin(1)], &[(&receive(0), 100_000), (&receive(2), 50_000)]);
    let outside = script(9);
    let b = pay(&[out(&a, 0)], &[(&outside, 30_000), (&change(0), 69_000)]);
    let c = pay(&[coin(3)], &[(&receive(2), 5_000)]);
    let d = pay(&[out(&b, 1), out(&a, 1)], &[(&receive(4), 118_500)]);
    for block in [vec![a], vec![b], vec![], vec![c], vec![d]] {
        world.push_block(block);
    }
    for _ in 0..3 {
        world.push_block(Vec::new());
    }
    world
}

fn query_at(at: BalancePoint) -> WalletQuery {
    let key = key();
    WalletQuery {
        script: key.stated_script(None).expect("script"),
        key,
        gap: GAP,
        at,
    }
}

fn query() -> WalletQuery {
    query_at(BalancePoint::Tip)
}

async fn wallet(h: &Harness, query: WalletQuery) -> Wallet {
    h.chain.wallet(query).await.expect("wallet").value
}

/// The sums agree with each other, whatever the wallet holds.
fn assert_adds_up(wallet: &Wallet) {
    let balances: u64 = wallet.addresses.iter().map(|a| a.balance).sum();
    assert_eq!(balances, wallet.totals.balance);
    let net: i64 = wallet.transactions.iter().map(|t| t.net).sum();
    assert_eq!(net, i64::try_from(wallet.totals.balance).expect("sats"));
    let last = wallet.balance_history.last().map_or(0, |p| p.balance);
    assert_eq!(last, wallet.totals.balance);
    assert_eq!(wallet.transactions_total, wallet.totals.tx_count);
}

fn history(wallet: &Wallet) -> Vec<(u32, u64)> {
    let points = wallet.balance_history.iter();
    points.map(|p| (p.height, p.balance)).collect()
}

fn used(wallet: &Wallet) -> Vec<(Chain, u32, u64)> {
    let addresses = wallet.addresses.iter();
    addresses.map(|a| (a.chain, a.index, a.balance)).collect()
}

#[tokio::test(start_paused = true)]
async fn the_wallet_adds_up_over_both_chains() {
    let h = Harness::start(wallet_world(), test_config());
    let got = wallet(&h, query()).await;
    assert!(got.complete);
    assert_eq!(got.script, WalletScript::P2wpkh);
    assert_eq!(got.script_from, ScriptFrom::Key);
    assert_eq!(
        used(&got),
        [
            (Chain::Receive, 0, 0),
            (Chain::Receive, 2, 5_000),
            (Chain::Receive, 4, 118_500),
            (Chain::Change, 0, 0),
        ]
    );
    let totals = got.totals;
    assert_eq!((totals.funded_sum, totals.spent_sum), (342_500, 219_000));
    assert_eq!((totals.balance, totals.tx_count), (123_500, 4));
    let expected = [(5, 150_000), (6, 119_000), (8, 124_000), (9, 123_500)];
    assert_eq!(history(&got), expected);
    assert_eq!(got.transactions[0].net, -500, "newest first: the transfer");
    let chains: Vec<_> = got
        .chains
        .iter()
        .map(|c| (c.used, c.last_used, c.scanned, c.next_unused))
        .collect();
    assert_eq!(chains, [(3, Some(4), 25, 5), (1, Some(0), 21, 1)]);
    let next = abyss_core::script::address_of(receive(5).as_bytes());
    assert_eq!(Some(&got.chains[0].next_address), next.as_ref());
    assert_adds_up(&got);
}

#[tokio::test(start_paused = true)]
async fn later_blocks_do_not_leak_into_an_earlier_height() {
    let h = Harness::start(wallet_world(), test_config());
    let got = wallet(&h, query_at(BalancePoint::Height(7))).await;
    assert!(got.complete);
    assert_eq!((got.height, got.totals.balance), (7, 119_000));
    assert_eq!(got.totals.tx_count, 2);
    assert_eq!(history(&got), [(5, 150_000), (6, 119_000)]);
    assert!(got.addresses.iter().all(|a| a.last_height <= Some(7)));
    assert_adds_up(&got);
    let above = h.chain.wallet(query_at(BalancePoint::Height(99))).await;
    assert!(matches!(above, Err(ExplorerError::BadRequest(_))));
}

/// What the fake node and index were asked: (lookups, address scans, blocks).
fn asked(world: &World) -> (usize, usize, usize) {
    (
        world.funding_probes.load(Ordering::SeqCst),
        world.funding_lookups.load(Ordering::SeqCst),
        world.total_fetches(),
    )
}

#[tokio::test(start_paused = true)]
async fn shared_blocks_are_fetched_once_and_a_second_request_scans_nothing() {
    let world = wallet_world();
    let h = Harness::start(Arc::clone(&world), test_config());
    let (_, _, before) = asked(&world);
    let first = wallet(&h, query()).await;
    let (probes, scans, fetched) = asked(&world);
    assert_eq!((probes, scans), (LOOKED_AT, USED));
    // Each transaction of this world has a block to itself, so these are block visits.
    let summed: u32 = first.addresses.iter().map(|a| a.tx_count).sum();
    assert_eq!((fetched - before, summed), (BUSY_HEIGHTS, HEIGHTS_SUMMED));

    let second = wallet(&h, query()).await;
    assert_eq!(second, first);
    let expected = (probes + LOOKED_AT - USED, scans, fetched);
    assert_eq!(asked(&world), expected);
}

#[tokio::test(start_paused = true)]
async fn an_xpub_takes_the_type_with_the_most_used_addresses() {
    let world = wallet_world();
    let legacy = paid_to(WalletScript::P2pkh, Chain::Receive, 1);
    world.push_block(vec![pay(&[coin(8)], &[(&legacy, 700)])]);
    let h = Harness::start(Arc::clone(&world), test_config());
    let mut query = query();
    query.key = WalletKey::parse(&xpub()).expect("xpub");
    query.script = None;
    let got = wallet(&h, query.clone()).await;
    assert_eq!(got.script, WalletScript::P2wpkh);
    assert_eq!(got.script_from, ScriptFrom::History);
    assert_eq!(got.other_scripts, [WalletScript::P2pkh]);
    assert_eq!(got.totals.balance, 123_500);

    query.script = Some((WalletScript::P2pkh, ScriptFrom::Request));
    let asked_for = wallet(&h, query).await;
    assert_eq!(asked_for.totals.balance, 700);
    assert!(asked_for.other_scripts.is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_empty_wallet_is_complete_and_proposes_the_first_addresses() {
    let h = Harness::start(World::synthetic(5), test_config());
    let got = wallet(&h, query()).await;
    assert!(got.complete && got.addresses.is_empty() && got.balance_history.is_empty());
    assert_eq!(got.totals, Default::default());
    assert!(got
        .chains
        .iter()
        .all(|c| c.next_unused == 0 && c.scanned == GAP));
}

#[tokio::test(start_paused = true)]
async fn an_address_the_pool_pays_is_used_and_pending() {
    let world = wallet_world();
    let payment = pay(&[coin(5)], &[(&receive(5), 4_000)]);
    let txid = world.add_mempool(payment, 150);
    let mut cfg = test_config();
    cfg.mempool_enabled = true;
    let h = Harness::start(Arc::clone(&world), cfg);
    eventually("the pool holds it", || async {
        h.core().mempool.contains(&txid)
    })
    .await;
    let got = wallet(&h, query()).await;
    let pending = got.addresses.iter().find(|a| a.pending).expect("pending");
    assert_eq!(
        (pending.index, pending.balance, pending.tx_count),
        (5, 0, 0)
    );
    assert!(pending.scan.complete && got.complete);
    assert_eq!(got.chains[0].next_unused, 6);
    assert_eq!(got.totals.balance, 123_500);
}

#[tokio::test(start_paused = true)]
async fn what_is_not_read_in_time_is_read_on() {
    let world = wallet_world();
    let mut cfg = test_config();
    cfg.address_idle_grace_secs = 120;
    let h = Harness::start(Arc::clone(&world), cfg);
    *world.block_delay.lock() = Duration::from_secs(10);
    let first = wallet(&h, query()).await;
    assert!(!first.complete);
    assert_eq!(first.addresses.len(), USED);
    *world.block_delay.lock() = Duration::ZERO;
    tokio::time::sleep(Duration::from_secs(30)).await;
    let second = wallet(&h, query()).await;
    assert!(second.complete);
    assert_eq!(second.totals.balance, 123_500);
}

#[tokio::test(start_paused = true)]
async fn a_reorg_in_the_middle_is_an_error_not_a_mixed_answer() {
    let world = wallet_world();
    let h = Harness::start(Arc::clone(&world), test_config());
    *world.block_delay.lock() = Duration::from_secs(1);
    let reorg = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        world.reorg(4, vec![Vec::new(); 9]);
        h.chain.sync_now().await.expect("reorg");
    };
    let (answer, ()) = tokio::join!(h.chain.wallet(query()), reorg);
    assert!(
        matches!(answer, Err(ExplorerError::Upstream(_))),
        "{answer:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn more_than_a_thousand_used_addresses_are_refused() {
    let world = World::synthetic(5);
    let scripts: Vec<ScriptBuf> = (0..=1_000).map(receive).collect();
    let outputs: Vec<_> = scripts.iter().map(|s| (s, 1_000)).collect();
    world.push_block(vec![pay(&[coin(1)], &outputs)]);
    let h = Harness::start(Arc::clone(&world), test_config());
    let answer = h.chain.wallet(query()).await;
    let Err(ExplorerError::TooLarge(message)) = answer else {
        panic!("{answer:?}")
    };
    assert!(message.contains("1000"), "{message}");
}

/// Receive addresses 0 and 1 paid at heights 10 and 11, address 2 first at height 120.
fn late_third_address() -> Arc<World> {
    let world = World::synthetic(10);
    world.push_block(vec![pay(&[coin(1)], &[(&receive(0), 1_000)])]);
    world.push_block(vec![pay(&[coin(2)], &[(&receive(1), 2_000)])]);
    for _ in 12..120 {
        world.push_block(Vec::new());
    }
    world.push_block(vec![pay(&[coin(3)], &[(&receive(2), 4_000)])]);
    for _ in 0..3 {
        world.push_block(Vec::new());
    }
    world
}

#[tokio::test(start_paused = true)]
async fn an_address_first_paid_later_is_not_in_an_earlier_report() {
    let h = Harness::start(late_third_address(), test_config());
    for (at, listed, balance) in [
        (BalancePoint::Height(100), 2, 3_000),
        (BalancePoint::Height(120), 3, 7_000),
        (BalancePoint::Tip, 3, 7_000),
    ] {
        let got = wallet(&h, query_at(at)).await;
        assert!(got.complete, "{at:?}");
        assert_eq!(got.addresses.len(), listed, "{at:?}");
        assert_eq!(
            got.totals.used_addresses,
            u32::try_from(listed).expect("small")
        );
        assert_eq!(got.totals.balance, balance, "{at:?}");
        assert_eq!(got.balance_history.len(), listed, "{at:?}");
        // The chains describe the present: an address nobody has used.
        assert_eq!((got.chains[0].used, got.chains[0].next_unused), (3, 3));
        assert_adds_up(&got);
    }
}

#[tokio::test(start_paused = true)]
async fn a_pending_address_is_only_in_the_report_of_the_tip() {
    let world = wallet_world();
    let payment = pay(&[coin(5)], &[(&receive(5), 4_000)]);
    let txid = world.add_mempool(payment, 150);
    let mut cfg = test_config();
    cfg.mempool_enabled = true;
    let h = Harness::start(Arc::clone(&world), cfg);
    eventually("the pool holds it", || async {
        h.core().mempool.contains(&txid)
    })
    .await;
    let tip = world.tip().0;
    let now = wallet(&h, query_at(BalancePoint::Height(tip))).await;
    assert!(now.addresses.iter().any(|a| a.pending));
    let before = wallet(&h, query_at(BalancePoint::Height(tip - 1))).await;
    assert!(before.addresses.iter().all(|a| !a.pending));
    assert_eq!(before.totals.used_addresses + 1, now.totals.used_addresses);
    assert_eq!(before.chains[0].next_unused, 6);
}

/// The server's default request timeout (`DEFAULT_REQUEST_TIMEOUT_MS`).
const SERVER_TIMEOUT: Duration = Duration::from_secs(30);

#[tokio::test(start_paused = true)]
async fn an_index_that_does_not_answer_is_given_up_before_the_server_would() {
    let world = wallet_world();
    let h = Harness::start(Arc::clone(&world), test_config());
    *world.funding_delay.lock() = SERVER_TIMEOUT * 4;
    let started = tokio::time::Instant::now();
    let answer = h.chain.wallet(query()).await;
    assert!(
        matches!(answer, Err(ExplorerError::TooBusy(_))),
        "{answer:?}"
    );
    assert!(started.elapsed() < SERVER_TIMEOUT);
}

#[tokio::test(start_paused = true)]
async fn a_slow_index_and_slow_blocks_still_answer_in_time() {
    let world = wallet_world();
    let h = Harness::start(Arc::clone(&world), test_config());
    // Two discovery batches, then histories that outlast their wait.
    *world.funding_delay.lock() = Duration::from_secs(8);
    *world.block_delay.lock() = SERVER_TIMEOUT;
    let started = tokio::time::Instant::now();
    let got = wallet(&h, query()).await;
    assert!(!got.complete);
    assert!(
        started.elapsed() < SERVER_TIMEOUT,
        "{:?}",
        started.elapsed()
    );
}

/// Everything written to the log, at every level.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Characters of the key that must appear nowhere.
const PIECE: usize = 12;

fn assert_no_key_in(what: &str, bytes: &[u8]) {
    for key in [ZPUB.to_owned(), xpub()] {
        // The first characters are the same for every key of a kind.
        for piece in key.as_bytes()[4..].windows(PIECE) {
            let found = bytes.windows(PIECE).any(|w| w == piece);
            assert!(!found, "a piece of the key is in {what}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn the_key_is_in_no_log_line_error_or_stored_row() {
    let log = Log::default();
    let writer = log.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .try_init()
        .expect("the only subscriber of these tests");
    let world = wallet_world();
    let h = Harness::start(Arc::clone(&world), test_config());
    let got = wallet(&h, query()).await;
    let above = h.chain.wallet(query_at(BalancePoint::Height(99))).await;
    let error = above.expect_err("above the tip");
    assert_no_key_in("an error", format!("{error} {error:?}").as_bytes());
    assert_no_key_in("the query", format!("{:?}", query()).as_bytes());
    assert_no_key_in("the answer", format!("{got:?}").as_bytes());

    let mut rows = 0;
    h.store
        .for_each_row(|key, value| {
            rows += 1;
            assert_no_key_in("a store key", key);
            assert_no_key_in("a stored value", value);
        })
        .expect("read");
    assert!(rows > USED, "the histories are stored: {rows}");
    let lines = log.0.lock().clone();
    assert!(String::from_utf8_lossy(&lines).contains("wallet discovered"));
    assert_no_key_in("the log", &lines);
}
