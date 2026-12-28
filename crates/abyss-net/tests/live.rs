//! Live tests against the real Core node. Run with `scripts/ps4-test.sh abyss-net live_ --nocapture`.
//! Env: ABYSS_RPC_URL, ABYSS_RPC_USER, ABYSS_RPC_PASS, ABYSS_P2P_ADDR.

use abyss_net::p2p::{connect, P2pConfig, P2pEvent, TxInvItem};
use abyss_net::rpc::{RpcClient, RpcConfig};
use bitcoin::BlockHash;
use std::str::FromStr;
use std::time::{Duration, Instant};

const PIZZA_TXID: &str = "a1075db55d416d3ca199f55b6084e2115b9345e16c5cf302fc80e9d5fbf5d48d";
const PIZZA_BLOCK: &str = "00000000152340ca42227603908689183edc47355204e7aca59383b0aaac1fd8";
const BENCH_BLOCKS: u32 = 50;
const MEMPOOL_WINDOW: Duration = Duration::from_secs(10);

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} must be set"))
}

fn rpc() -> RpcClient {
    RpcClient::new(RpcConfig::new(
        env("ABYSS_RPC_URL"),
        env("ABYSS_RPC_USER"),
        env("ABYSS_RPC_PASS"),
    ))
    .expect("rpc client")
}

fn p2p_addr() -> std::net::SocketAddr {
    env("ABYSS_P2P_ADDR")
        .parse()
        .expect("ABYSS_P2P_ADDR host:port")
}

async fn wait_connected(events: &mut tokio::sync::mpsc::Receiver<P2pEvent>) -> P2pEvent {
    let wait = async {
        loop {
            match events.recv().await.expect("events open") {
                event @ P2pEvent::Connected { .. } => return event,
                other => println!("event while connecting: {other:?}"),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), wait)
        .await
        .expect("handshake within 20s")
}

#[tokio::test]
#[ignore = "live: needs Core RPC (ABYSS_RPC_*)"]
async fn live_rpc_getblockchaininfo() {
    let info = rpc().getblockchaininfo().await.expect("getblockchaininfo");
    println!(
        "chain={} blocks={} headers={} ibd={}",
        info.chain, info.blocks, info.headers, info.initial_block_download
    );
    assert_eq!(info.chain, "main");
    assert!(info.blocks > 900_000);
}

#[tokio::test]
#[ignore = "live: needs Core RPC (ABYSS_RPC_*)"]
async fn live_rpc_pizza_tx_v2_has_prevouts_and_fee() {
    let txid = PIZZA_TXID.parse().expect("txid");
    let block = BlockHash::from_str(PIZZA_BLOCK).expect("hash");
    let started = Instant::now();
    let tx = rpc()
        .getrawtransaction_v2(&txid, Some(&block))
        .await
        .expect("v2");
    println!(
        "pizza v2 in {:?}: fee={:?} sats, vin={} vout={}",
        started.elapsed(),
        tx.fee,
        tx.vin.len(),
        tx.vout.len()
    );
    for vin in &tx.vin {
        println!("  prevout={:?}", vin.prevout.as_ref().map(|p| p.value));
    }
    let inputs: u64 = tx
        .vin
        .iter()
        .map(|v| v.prevout.as_ref().expect("prevout present").value)
        .sum();
    let outputs: u64 = tx.vout.iter().map(|v| v.value).sum();
    assert_eq!(tx.fee, Some(inputs - outputs));
    assert_eq!(tx.blockhash, Some(block));
    let raw = rpc()
        .getrawtransaction_raw(&txid, Some(&block))
        .await
        .expect("raw");
    assert_eq!(raw.len() as u32, tx.size);
}

#[tokio::test]
#[ignore = "live: needs Core RPC (ABYSS_RPC_*)"]
async fn live_rpc_getblockstats_and_header() {
    let client = rpc();
    let tip = client.getblockcount().await.expect("count");
    let hash = client.getblockhash(tip - 10).await.expect("hash");
    let stats = client.getblockstats(&hash).await.expect("stats");
    let header = client.getblockheader(&hash).await.expect("header");
    println!("height {} stats {stats:?}", header.height);
    assert_eq!(header.height, tip - 10);
    assert!(stats.inputs > 0 && stats.outputs > 0 && stats.subsidy > 0);
}

#[tokio::test]
#[ignore = "live: needs Core RPC (ABYSS_RPC_*)"]
async fn live_rpc_block_v3_matches_stats() {
    let client = rpc();
    let hash = client
        .getblockhash(client.getblockcount().await.expect("count") - 20)
        .await
        .expect("hash");
    let started = Instant::now();
    let block = client.getblock_v3(&hash).await.expect("v3");
    println!(
        "getblock v3: {} txs in {:?}",
        block.tx.len(),
        started.elapsed()
    );
    let stats = client.getblockstats(&hash).await.expect("stats");
    let fees: u64 = block.tx.iter().filter_map(|t| t.fee).sum();
    assert_eq!(fees, stats.fees);
}

#[tokio::test]
#[ignore = "live: needs Core P2P (ABYSS_P2P_ADDR)"]
async fn live_p2p_handshake() {
    let (handle, mut events) = connect(p2p_addr(), P2pConfig::default());
    let event = wait_connected(&mut events).await;
    println!("{event:?}");
    let tip = rpc().getbestblockhash().await.expect("tip");
    let headers = handle.get_headers(&[tip], None).await.expect("getheaders");
    println!("headers after tip: {}", headers.len());
}

#[tokio::test]
#[ignore = "live: needs Core RPC + P2P; heaviest test, run at most 3 times"]
async fn live_fetch_last_50_blocks_p2p_vs_rpc() {
    let client = rpc();
    let tip = client.getblockcount().await.expect("count");
    let mut hashes = Vec::new();
    for height in (tip - BENCH_BLOCKS)..tip {
        hashes.push(client.getblockhash(height).await.expect("hash"));
    }
    let (handle, mut events) = connect(p2p_addr(), P2pConfig::default());
    wait_connected(&mut events).await;

    let started = Instant::now();
    let mut stream = handle.get_blocks(&hashes);
    let mut p2p_blocks = Vec::new();
    while let Some(item) = stream.next().await {
        p2p_blocks.push(item.expect("p2p block"));
    }
    let p2p_elapsed = started.elapsed();
    let p2p_bytes: usize = p2p_blocks.iter().map(|(_, b)| b.len()).sum();

    let started = Instant::now();
    let mut tasks = tokio::task::JoinSet::new();
    for hash in hashes.clone() {
        let client = client.clone();
        tasks.spawn(async move { (hash, client.getblock_raw(&hash).await.expect("rpc block")) });
    }
    let mut rpc_blocks = std::collections::HashMap::new();
    while let Some(done) = tasks.join_next().await {
        let (hash, raw) = done.expect("join");
        rpc_blocks.insert(hash, raw);
    }
    let rpc_elapsed = started.elapsed();
    let rpc_bytes: usize = rpc_blocks.values().map(Vec::len).sum();

    for (hash, bytes) in &p2p_blocks {
        assert_eq!(
            &bytes[..],
            &rpc_blocks[hash][..],
            "block {hash} differs between P2P and RPC"
        );
    }
    assert_eq!(p2p_blocks.len(), BENCH_BLOCKS as usize);
    report("P2P  (in-flight 16)", p2p_elapsed, p2p_bytes);
    report("RPC  (4 connections)", rpc_elapsed, rpc_bytes);
}

fn report(label: &str, elapsed: Duration, bytes: usize) {
    let secs = elapsed.as_secs_f64();
    println!(
        "RESULT {label}: {} blocks, {:.1} MB in {:.0} ms = {:.1} ms/block, {:.1} MB/s",
        BENCH_BLOCKS,
        bytes as f64 / 1e6,
        secs * 1e3,
        secs * 1e3 / f64::from(BENCH_BLOCKS),
        bytes as f64 / 1e6 / secs
    );
}

#[tokio::test]
#[ignore = "live: needs Core P2P with mempool permission (ABYSS_P2P_ADDR)"]
async fn live_p2p_bip35_mempool_for_10s() {
    let (handle, mut events) = connect(p2p_addr(), P2pConfig::default());
    wait_connected(&mut events).await;
    handle.request_mempool().await.expect("mempool request");
    let deadline = tokio::time::Instant::now() + MEMPOOL_WINDOW;
    let mut announced = Vec::new();
    loop {
        match tokio::time::timeout_at(deadline, events.recv()).await {
            Err(_) => break,
            Ok(Some(P2pEvent::TxInv(items))) => announced.extend(items),
            Ok(Some(P2pEvent::Disconnected { reason })) => {
                println!("RESULT Core disconnected us: {reason}");
                break;
            }
            Ok(Some(other)) => println!("event: {other:?}"),
            Ok(None) => break,
        }
    }
    let wtx = announced
        .iter()
        .filter(|i| matches!(i, TxInvItem::Wtxid(_)))
        .count();
    println!(
        "RESULT mempool inv items in {MEMPOOL_WINDOW:?}: {} ({wtx} wtxid)",
        announced.len()
    );
    let sample: Vec<_> = announced
        .iter()
        .filter_map(|i| {
            if let TxInvItem::Wtxid(w) = i {
                Some(*w)
            } else {
                None
            }
        })
        .take(3)
        .collect();
    let mut stream = handle.get_txs_by_wtxid(&sample);
    while let Some(item) = stream.next().await {
        match item {
            Ok((wtxid, raw)) => println!("fetched tx wtxid={wtxid} {} bytes", raw.len()),
            Err(e) => println!("tx fetch: {e}"),
        }
    }
}
