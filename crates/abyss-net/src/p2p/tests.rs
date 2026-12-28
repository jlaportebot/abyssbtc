use super::frame::{self, read_frame, FrameError, INLINE_HASH_MAX, MAINNET_MAGIC, MAX_PAYLOAD_LEN};
use super::msg::{self, MSG_WITNESS_BLOCK, MSG_WITNESS_TX};
use super::*;
use bitcoin::consensus::encode::serialize;
use bitcoin::hashes::sha256d;
use bitcoin::{
    absolute, transaction, Amount, OutPoint, ScriptBuf, Sequence, Transaction, TxIn, TxOut, Witness,
};
use std::future::Future;
use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt, DuplexStream};

const MAGIC: [u8; 4] = MAINNET_MAGIC;

// ---------- framing ----------

#[tokio::test]
async fn frame_roundtrips_payload() {
    let bytes = frame::encode(MAGIC, "ping", &[1, 2, 3, 4, 5, 6, 7, 8]);
    let frame = read_frame(&mut bytes.as_slice(), MAGIC)
        .await
        .expect("frame");
    assert_eq!(frame.name(), b"ping");
    assert_eq!(&frame.payload[..], &[1, 2, 3, 4, 5, 6, 7, 8]);
}

#[tokio::test]
async fn frame_roundtrips_empty_payload() {
    let bytes = frame::encode(MAGIC, "verack", &[]);
    let frame = read_frame(&mut bytes.as_slice(), MAGIC)
        .await
        .expect("frame");
    assert_eq!(frame.name(), b"verack");
    assert!(frame.payload.is_empty());
}

#[tokio::test]
async fn frame_rejects_checksum_mismatch() {
    let mut bytes = frame::encode(MAGIC, "ping", &[9; 8]);
    *bytes.last_mut().expect("payload byte") ^= 0xff;
    let err = read_frame(&mut bytes.as_slice(), MAGIC)
        .await
        .expect_err("bad checksum");
    assert!(
        matches!(err, FrameError::BadChecksum(ref name) if name == "ping"),
        "{err}"
    );
}

/// Whether the first poll of a frame whose bytes are all there finishes while the sole
/// blocking thread is held busy (proves inline vs `spawn_blocking` without racing the CPU).
fn frame_is_read_in_one_poll(len: usize) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .build()
        .expect("runtime");
    rt.block_on(async move {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let hold = tokio::task::spawn_blocking(move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        });
        entered_rx.recv().expect("blocking thread entered");
        let payload: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
        let bytes = frame::encode(MAGIC, "block", &payload);
        let mut input = bytes.as_slice();
        let mut reading = std::pin::pin!(read_frame(&mut input, MAGIC));
        let first =
            std::future::poll_fn(|cx| std::task::Poll::Ready(reading.as_mut().poll(cx))).await;
        let _ = release_tx.send(());
        let (in_one_poll, frame) = match first {
            std::task::Poll::Ready(frame) => (true, frame),
            std::task::Poll::Pending => (false, reading.await),
        };
        hold.await.expect("hold task");
        assert_eq!(frame.expect("frame").payload, payload);
        in_one_poll
    })
}

#[test]
fn a_large_payload_is_hashed_off_the_async_worker() {
    assert!(!frame_is_read_in_one_poll(INLINE_HASH_MAX + 1));
    assert!(frame_is_read_in_one_poll(INLINE_HASH_MAX));
}

#[tokio::test]
async fn frame_rejects_a_large_payload_with_a_wrong_checksum() {
    let mut bytes = frame::encode(MAGIC, "block", &vec![7; INLINE_HASH_MAX + 1]);
    *bytes.last_mut().expect("payload") ^= 1;
    let err = read_frame(&mut bytes.as_slice(), MAGIC)
        .await
        .expect_err("bad checksum");
    assert!(matches!(err, FrameError::BadChecksum(name) if name == "block"));
}

#[tokio::test]
async fn frame_rejects_oversized_length_before_allocating() {
    let mut bytes = frame::encode(MAGIC, "block", &[]);
    bytes[16..20].copy_from_slice(&((MAX_PAYLOAD_LEN as u32) + 1).to_le_bytes());
    let err = read_frame(&mut bytes.as_slice(), MAGIC)
        .await
        .expect_err("oversized");
    assert!(matches!(err, FrameError::Oversized(_)), "{err}");
}

#[tokio::test]
async fn frame_rejects_wrong_magic_and_bad_command() {
    let bytes = frame::encode([0, 1, 2, 3], "ping", &[]);
    assert!(matches!(
        read_frame(&mut bytes.as_slice(), MAGIC).await,
        Err(FrameError::BadMagic(_))
    ));
    let mut bytes = frame::encode(MAGIC, "ping", &[]);
    bytes[4 + 6] = b'x';
    assert!(matches!(
        read_frame(&mut bytes.as_slice(), MAGIC).await,
        Err(FrameError::BadCommand)
    ));
}

#[tokio::test]
async fn frame_reports_eof_on_truncated_payload() {
    let bytes = frame::encode(MAGIC, "tx", &[7; 100]);
    let err = read_frame(&mut &bytes[..bytes.len() - 10], MAGIC)
        .await
        .expect_err("eof");
    assert!(matches!(err, FrameError::Io(_)), "{err}");
}

// ---------- message codecs ----------

fn sample_tx(with_witness: bool) -> Transaction {
    let witness = if with_witness {
        Witness::from_slice(&[vec![1u8; 64], vec![2u8; 33]])
    } else {
        Witness::new()
    };
    Transaction {
        version: transaction::Version::TWO,
        lock_time: absolute::LockTime::ZERO,
        input: vec![TxIn {
            previous_output: OutPoint::null(),
            script_sig: ScriptBuf::new(),
            sequence: Sequence::MAX,
            witness,
        }],
        output: vec![TxOut {
            value: Amount::from_sat(5),
            script_pubkey: ScriptBuf::from_bytes(vec![0x51]),
        }],
    }
}

#[test]
fn tx_ids_match_bitcoin_crate_for_segwit_and_legacy() {
    for with_witness in [true, false] {
        let tx = sample_tx(with_witness);
        let (txid, wtxid) = msg::tx_ids(&serialize(&tx)).expect("ids");
        assert_eq!(txid, tx.compute_txid(), "witness={with_witness}");
        assert_eq!(wtxid, tx.compute_wtxid());
    }
}

#[test]
fn tx_ids_rejects_truncated_segwit_tx() {
    let raw = serialize(&sample_tx(true));
    assert!(msg::tx_ids(&raw[..raw.len() - 6]).is_err());
}

#[test]
fn inv_roundtrips_and_strips_witness_flag() {
    let payload = msg::encode_getdata(&[(MSG_WITNESS_TX, [1; 32]), (MSG_WITNESS_BLOCK, [2; 32])]);
    let items = msg::parse_inv(&payload).expect("inv");
    assert_eq!((items[0].kind, items[0].hash), (msg::MSG_TX, [1; 32]));
    assert_eq!((items[1].kind, items[1].hash), (msg::MSG_BLOCK, [2; 32]));
}

#[test]
fn inv_rejects_truncated_and_huge_counts() {
    assert_eq!(
        msg::parse_inv(&[2, 1, 0, 0, 0]),
        Err(msg::MsgError::Truncated)
    );
    let mut huge = vec![0xfe];
    huge.extend_from_slice(&1_000_000u32.to_le_bytes());
    assert!(matches!(
        msg::parse_inv(&huge),
        Err(msg::MsgError::TooMany { .. })
    ));
}

#[test]
fn version_payload_parses_back() {
    let parsed = msg::parse_version(&msg::version_payload(7)).expect("version");
    assert_eq!(
        (
            parsed.version,
            parsed.user_agent.as_str(),
            parsed.start_height
        ),
        (70016, "/abyss:0.2.0/", 0)
    );
}

#[test]
fn headers_parse_and_reject_garbage() {
    let header = genesis_header();
    let mut payload = vec![1u8];
    payload.extend_from_slice(&serialize(&header));
    payload.push(0);
    assert_eq!(msg::parse_headers(&payload).expect("headers"), vec![header]);
    assert!(msg::parse_headers(&payload[..40]).is_err());
}

fn genesis_header() -> Header {
    bitcoin::blockdata::constants::genesis_block(bitcoin::Network::Bitcoin).header
}

// ---------- scripted fake peer ----------

struct FakePeer {
    io: DuplexStream,
}

impl FakePeer {
    async fn recv(&mut self) -> (String, Vec<u8>) {
        let frame = read_frame(&mut self.io, MAGIC)
            .await
            .expect("frame from client");
        (
            String::from_utf8_lossy(frame.name()).into_owned(),
            frame.payload.to_vec(),
        )
    }

    async fn send(&mut self, command: &str, payload: &[u8]) {
        self.io
            .write_all(&frame::encode(MAGIC, command, payload))
            .await
            .expect("send");
    }

    async fn handshake(&mut self) {
        assert_eq!(self.recv().await.0, "version");
        self.send("version", &msg::version_payload(1)).await;
        let names: Vec<_> = [
            self.recv().await.0,
            self.recv().await.0,
            self.recv().await.0,
        ]
        .into();
        assert_eq!(names, ["wtxidrelay", "sendaddrv2", "verack"]);
        self.send("verack", &[]).await;
        assert_eq!(self.recv().await.0, "sendheaders");
    }

    async fn recv_getdata(&mut self) -> (u32, [u8; 32]) {
        let (name, payload) = self.recv().await;
        assert_eq!(name, "getdata");
        let item = msg::parse_inv(&payload).expect("getdata")[0];
        let raw_type = u32::from_le_bytes(payload[1..5].try_into().expect("type"));
        (raw_type, item.hash)
    }
}

struct QueueDialer(mpsc::UnboundedReceiver<DuplexStream>);

impl Dialer for QueueDialer {
    type Io = DuplexStream;

    async fn dial(&mut self) -> std::io::Result<DuplexStream> {
        self.0
            .recv()
            .await
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::ConnectionRefused))
    }
}

fn test_config() -> P2pConfig {
    P2pConfig {
        backoff_initial: Duration::from_millis(100),
        backoff_max: Duration::from_millis(400),
        ..P2pConfig::default()
    }
}

struct Rig {
    handle: P2pHandle,
    events: mpsc::Receiver<P2pEvent>,
    dial: mpsc::UnboundedSender<DuplexStream>,
}

impl Rig {
    fn new(cfg: P2pConfig) -> Self {
        let (dial, queue) = mpsc::unbounded_channel();
        let (handle, events) = spawn_supervisor(QueueDialer(queue), cfg);
        Self {
            handle,
            events,
            dial,
        }
    }

    async fn peer(&mut self) -> FakePeer {
        let (client, server) = duplex(8 * 1024 * 1024);
        self.dial.send(client).expect("dial queue");
        let mut peer = FakePeer { io: server };
        peer.handshake().await;
        assert!(matches!(
            self.events.recv().await,
            Some(P2pEvent::Connected { .. })
        ));
        peer
    }
}

fn fake_block(nonce: u32) -> (BlockHash, Vec<u8>) {
    let mut block = vec![0u8; 80 + 50];
    block[76..80].copy_from_slice(&nonce.to_le_bytes());
    let hash = BlockHash::from_byte_array(sha256d::Hash::hash(&block[..80]).to_byte_array());
    (hash, block)
}

#[tokio::test]
async fn handshake_sends_expected_sequence_and_reports_connected() {
    let mut rig = Rig::new(test_config());
    let (client, server) = duplex(65536);
    rig.dial.send(client).expect("dial");
    let mut peer = FakePeer { io: server };
    peer.handshake().await;
    match rig.events.recv().await {
        Some(P2pEvent::Connected {
            user_agent,
            version,
            ..
        }) => {
            assert_eq!((user_agent.as_str(), version), ("/abyss:0.2.0/", 70016));
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn pipelines_blocks_and_matches_by_hash_ignoring_unsolicited() {
    let mut rig = Rig::new(test_config());
    let mut peer = rig.peer().await;
    let blocks: Vec<_> = (1..=3).map(fake_block).collect();
    let hashes: Vec<_> = blocks.iter().map(|b| b.0).collect();
    let mut stream = rig.handle.get_blocks(&hashes);
    for (hash, _) in &blocks {
        let (kind, got) = peer.recv_getdata().await;
        assert_eq!((kind, got), (MSG_WITNESS_BLOCK, hash.to_byte_array()));
    }
    peer.send("block", &fake_block(99).1).await;
    for (_, raw) in &blocks {
        peer.send("block", raw).await;
    }
    for (hash, raw) in &blocks {
        let (got_hash, got_raw) = stream.next().await.expect("item").expect("ok");
        assert_eq!((got_hash, &got_raw[..]), (*hash, &raw[..]));
    }
    assert!(stream.next().await.is_none());
}

#[tokio::test]
async fn limits_outstanding_getdata_to_max_in_flight() {
    let mut rig = Rig::new(P2pConfig {
        max_in_flight: 2,
        ..test_config()
    });
    let mut peer = rig.peer().await;
    let blocks: Vec<_> = (1..=3).map(fake_block).collect();
    let hashes: Vec<_> = blocks.iter().map(|b| b.0).collect();
    let mut stream = rig.handle.get_blocks(&hashes);
    peer.recv_getdata().await;
    peer.recv_getdata().await;
    let third = timeout(Duration::from_millis(100), peer.recv()).await;
    assert!(third.is_err(), "third getdata must wait for a free slot");
    peer.send("block", &blocks[0].1).await;
    stream.next().await.expect("first").expect("ok");
    assert_eq!(peer.recv_getdata().await.1, blocks[2].0.to_byte_array());
    peer.send("block", &blocks[1].1).await;
    peer.send("block", &blocks[2].1).await;
    assert!(stream.next().await.expect("second").is_ok());
    assert!(stream.next().await.expect("third").is_ok());
}

#[tokio::test]
async fn reports_notfound_for_blocks_and_txs() {
    let mut rig = Rig::new(test_config());
    let mut peer = rig.peer().await;
    let (hash, _) = fake_block(1);
    let block = rig.handle.get_block(&hash);
    let txid = Txid::from_byte_array([5; 32]);
    let tx = rig.handle.get_tx(&txid);
    let script = async {
        let (kind, h) = peer.recv_getdata().await;
        peer.send("notfound", &msg::encode_getdata(&[(kind, h)]))
            .await;
        let (kind, h) = peer.recv_getdata().await;
        peer.send("notfound", &msg::encode_getdata(&[(kind, h)]))
            .await;
    };
    let (block, tx, ()) = tokio::join!(block, tx, script);
    assert!(matches!(block, Err(P2pError::NotFound { .. })), "{block:?}");
    assert!(matches!(tx, Err(P2pError::NotFound { .. })), "{tx:?}");
}

#[tokio::test]
async fn matches_tx_replies_by_computed_txid_and_wtxid() {
    let mut rig = Rig::new(test_config());
    let mut peer = rig.peer().await;
    let tx = sample_tx(true);
    let raw = serialize(&tx);
    let txid = tx.compute_txid();
    let by_txid = rig.handle.get_tx(&txid);
    let script = async {
        let (kind, hash) = peer.recv_getdata().await;
        assert_eq!(
            (kind, hash),
            (MSG_WITNESS_TX, tx.compute_txid().to_byte_array())
        );
        peer.send("tx", &raw).await;
    };
    let (got, ()) = tokio::join!(by_txid, script);
    assert_eq!(&got.expect("tx")[..], &raw[..]);

    let mut stream = rig.handle.get_txs_by_wtxid(&[tx.compute_wtxid()]);
    let (kind, _) = peer.recv_getdata().await;
    assert_eq!(kind, msg::MSG_WTX);
    peer.send("tx", &raw).await;
    let (wtxid, bytes) = stream.next().await.expect("item").expect("ok");
    assert_eq!((wtxid, &bytes[..]), (tx.compute_wtxid(), &raw[..]));
}

#[tokio::test]
async fn answers_peer_ping_with_same_nonce() {
    let mut rig = Rig::new(test_config());
    let mut peer = rig.peer().await;
    peer.send("ping", &42u64.to_le_bytes()).await;
    assert_eq!(
        peer.recv().await,
        ("pong".to_owned(), 42u64.to_le_bytes().to_vec())
    );
}

#[tokio::test(start_paused = true)]
async fn sends_periodic_ping_and_stays_up_when_ponged() {
    let cfg = P2pConfig {
        ping_interval: Duration::from_secs(10),
        ping_timeout: Duration::from_secs(5),
        ..test_config()
    };
    let mut rig = Rig::new(cfg);
    let mut peer = rig.peer().await;
    for _ in 0..3 {
        let (name, nonce) = peer.recv().await;
        assert_eq!(name, "ping");
        peer.send("pong", &nonce).await;
    }
    assert!(
        timeout(Duration::from_secs(1), rig.events.recv())
            .await
            .is_err(),
        "no disconnect while ponged"
    );
}

#[tokio::test(start_paused = true)]
async fn disconnects_when_ping_goes_unanswered() {
    let cfg = P2pConfig {
        ping_interval: Duration::from_secs(10),
        ping_timeout: Duration::from_secs(5),
        ..test_config()
    };
    let mut rig = Rig::new(cfg);
    let mut peer = rig.peer().await;
    assert_eq!(peer.recv().await.0, "ping");
    match rig.events.recv().await {
        Some(P2pEvent::Disconnected { reason }) => assert_eq!(reason, "ping timeout"),
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn reconnects_after_peer_drops_and_fails_inflight_requests() {
    let mut rig = Rig::new(test_config());
    let peer = rig.peer().await;
    let mut stream = rig.handle.get_blocks(&[fake_block(1).0]);
    let mut peer = peer;
    peer.recv_getdata().await;
    drop(peer);
    let err = stream.next().await.expect("item").expect_err("lost");
    assert!(matches!(err, P2pError::Disconnected), "{err}");
    assert!(matches!(
        rig.events.recv().await,
        Some(P2pEvent::Disconnected { .. })
    ));
    let mut second = rig.peer().await;
    peer_ping_roundtrip(&mut second).await;
}

async fn peer_ping_roundtrip(peer: &mut FakePeer) {
    peer.send("ping", &1u64.to_le_bytes()).await;
    assert_eq!(peer.recv().await.0, "pong");
}

#[tokio::test(start_paused = true)]
async fn fails_requests_fast_while_disconnected() {
    let rig = Rig::new(test_config());
    let err = rig
        .handle
        .get_block(&fake_block(1).0)
        .await
        .expect_err("no peer");
    assert!(matches!(err, P2pError::NotConnected), "{err}");
    assert!(matches!(
        rig.handle.request_mempool().await,
        Err(P2pError::NotConnected)
    ));
    drop(rig.dial);
}

#[tokio::test]
async fn announced_headers_become_events_but_getheaders_replies_go_to_caller() {
    let mut rig = Rig::new(test_config());
    let mut peer = rig.peer().await;
    let header = genesis_header();
    let mut payload = vec![1u8];
    payload.extend_from_slice(&serialize(&header));
    payload.push(0);
    peer.send("headers", &payload).await;
    match rig.events.recv().await {
        Some(P2pEvent::Headers(h)) => assert_eq!(h, vec![header]),
        other => panic!("unexpected {other:?}"),
    }
    let locator = [header.block_hash()];
    let call = rig.handle.get_headers(&locator, None);
    let script = async {
        let (name, _) = peer.recv().await;
        assert_eq!(name, "getheaders");
        peer.send("headers", &payload).await;
    };
    let (got, ()) = tokio::join!(call, script);
    assert_eq!(got.expect("headers"), vec![header]);
}

#[tokio::test]
async fn get_headers_times_out_when_peer_is_silent() {
    let mut rig = Rig::new(P2pConfig {
        request_timeout: Duration::from_millis(100),
        ..test_config()
    });
    let _peer = rig.peer().await;
    assert!(matches!(
        rig.handle.get_headers(&[], None).await,
        Err(P2pError::Timeout)
    ));
}

#[tokio::test]
async fn mempool_request_yields_tx_inv_events_and_block_inv() {
    let mut rig = Rig::new(test_config());
    let mut peer = rig.peer().await;
    rig.handle.request_mempool().await.expect("sent");
    assert_eq!(peer.recv().await.0, "mempool");
    let wtx = msg::encode_getdata(&[(msg::MSG_WTX, [3; 32]), (msg::MSG_WTX, [4; 32])]);
    peer.send("inv", &wtx).await;
    peer.send("inv", &msg::encode_getdata(&[(msg::MSG_BLOCK, [9; 32])]))
        .await;
    match rig.events.recv().await {
        Some(P2pEvent::TxInv(items)) => {
            assert_eq!(
                items,
                vec![
                    TxInvItem::Wtxid(Wtxid::from_byte_array([3; 32])),
                    TxInvItem::Wtxid(Wtxid::from_byte_array([4; 32]))
                ]
            );
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(
        matches!(rig.events.recv().await, Some(P2pEvent::BlockInv(h)) if h == vec![BlockHash::from_byte_array([9; 32])])
    );
}

#[tokio::test]
async fn slow_event_consumer_loses_nothing_and_blocks_the_reader() {
    let mut rig = Rig::new(P2pConfig {
        event_capacity: 1,
        ..test_config()
    });
    let mut peer = rig.peer().await;
    for n in 0..5u8 {
        peer.send("inv", &msg::encode_getdata(&[(msg::MSG_WTX, [n; 32])]))
            .await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    for n in 0..5u8 {
        match rig.events.recv().await {
            Some(P2pEvent::TxInv(items)) => assert_eq!(
                items,
                vec![TxInvItem::Wtxid(Wtxid::from_byte_array([n; 32]))]
            ),
            other => panic!("unexpected {other:?}"),
        }
    }
}

#[tokio::test]
async fn protocol_violation_ends_session() {
    let mut rig = Rig::new(test_config());
    let mut peer = rig.peer().await;
    peer.io
        .write_all(&frame::encode([1, 2, 3, 4], "ping", &[]))
        .await
        .expect("write");
    match rig.events.recv().await {
        Some(P2pEvent::Disconnected { reason }) => assert!(reason.contains("magic"), "{reason}"),
        other => panic!("unexpected {other:?}"),
    }
    let mut buf = [0u8; 1];
    let _ = peer.io.read(&mut buf).await;
}
