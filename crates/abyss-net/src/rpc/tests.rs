use super::*;
use crate::{in_lane, Lane};
use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use parking_lot::Mutex;
use std::future::Future;
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;

const PIZZA_TXID: &str = "a1075db55d416d3ca199f55b6084e2115b9345e16c5cf302fc80e9d5fbf5d48d";
const PIZZA_BLOCK: &str = "00000000152340ca42227603908689183edc47355204e7aca59383b0aaac1fd8";

pub(super) struct SeenRequest {
    pub(super) path: String,
    pub(super) auth: Option<String>,
    body: serde_json::Value,
}

pub(super) enum Reply {
    Bytes(u16, Vec<u8>),
    Json(u16, String),
    Hang,
    Abort,
}

type Handler = dyn Fn(usize, &SeenRequest) -> Reply + Send + Sync;

pub(super) struct Mock {
    pub(super) url: String,
    pub(super) seen: Arc<Mutex<Vec<SeenRequest>>>,
}

pub(super) async fn spawn_mock(handler: Box<Handler>) -> Mock {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let url = format!("http://{}", listener.local_addr().expect("mock addr"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let handler: Arc<Handler> = Arc::from(handler);
    let counter = Arc::new(AtomicUsize::new(0));
    let seen_for_task = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let (handler, counter, seen) =
                (handler.clone(), counter.clone(), seen_for_task.clone());
            tokio::spawn(async move {
                let service = service_fn(move |req: hyper::Request<Incoming>| {
                    let (handler, counter, seen) = (handler.clone(), counter.clone(), seen.clone());
                    async move {
                        let auth = req
                            .headers()
                            .get("authorization")
                            .map(|v| v.to_str().unwrap_or("").to_owned());
                        let path = req.uri().path().to_owned();
                        let bytes = req
                            .into_body()
                            .collect()
                            .await
                            .map_err(|_| "body")
                            .map(|b| b.to_bytes());
                        let body =
                            serde_json::from_slice(&bytes.unwrap_or_default()).unwrap_or_default();
                        let request = SeenRequest { path, auth, body };
                        let attempt = counter.fetch_add(1, Ordering::SeqCst);
                        let reply = handler(attempt, &request);
                        seen.lock().push(request);
                        match reply {
                            Reply::Bytes(status, bytes) => Ok(hyper::Response::builder()
                                .status(status)
                                .body(http_body_util::Full::new(Bytes::from(bytes)))
                                .expect("response")),
                            Reply::Json(status, text) => Ok(hyper::Response::builder()
                                .status(status)
                                .body(http_body_util::Full::new(Bytes::from(text)))
                                .expect("response")),
                            Reply::Hang => {
                                tokio::time::sleep(Duration::from_secs(3600)).await;
                                Err("hung")
                            }
                            Reply::Abort => Err("abort"),
                        }
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    Mock { url, seen }
}

fn ok(result: &str) -> Reply {
    Reply::Json(
        200,
        format!(r#"{{"result":{result},"error":null,"id":"abyss"}}"#),
    )
}

fn client(mock: &Mock) -> RpcClient {
    RpcClient::new(RpcConfig::new(&mock.url, "user", "pass")).expect("client")
}

#[tokio::test]
async fn sends_basic_auth_and_method_params() {
    let mock = spawn_mock(Box::new(|_, _| ok("123"))).await;
    let count = client(&mock).getblockcount().await.expect("call");
    assert_eq!(count, 123);
    let seen = mock.seen.lock();
    let expected = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("user:pass")
    );
    assert_eq!(seen[0].auth.as_deref(), Some(expected.as_str()));
    assert_eq!(seen[0].body["method"], "getblockcount");
}

#[tokio::test]
async fn omits_blockhash_param_when_none() {
    let mock = spawn_mock(Box::new(|_, _| ok(r#""00ff""#))).await;
    let txid = Txid::from_str(PIZZA_TXID).expect("txid");
    let raw = client(&mock)
        .getrawtransaction_raw(&txid, None)
        .await
        .expect("call");
    assert_eq!(raw, vec![0x00, 0xff]);
    let block = BlockHash::from_str(PIZZA_BLOCK).expect("hash");
    client(&mock)
        .getrawtransaction_raw(&txid, Some(&block))
        .await
        .expect("call");
    let seen = mock.seen.lock();
    assert_eq!(seen[0].body["params"], serde_json::json!([PIZZA_TXID, 0]));
    assert_eq!(
        seen[1].body["params"],
        serde_json::json!([PIZZA_TXID, 0, PIZZA_BLOCK])
    );
}

#[tokio::test]
async fn maps_rpc_error_body_to_rpc_error() {
    let body = r#"{"result":null,"error":{"code":-5,"message":"No such mempool transaction"},"id":"abyss"}"#;
    let mock = spawn_mock(Box::new(move |_, _| Reply::Json(500, body.into()))).await;
    let txid = Txid::from_str(PIZZA_TXID).expect("txid");
    let err = client(&mock)
        .getmempoolentry(&txid)
        .await
        .expect_err("must fail");
    assert!(err.is_not_found(), "{err}");
    assert!(err.to_string().contains("getmempoolentry"), "{err}");
}

#[tokio::test]
async fn maps_http_status_without_json_body() {
    let mock = spawn_mock(Box::new(|_, _| Reply::Json(401, String::new()))).await;
    let err = client(&mock).getblockcount().await.expect_err("must fail");
    assert!(
        matches!(
            err,
            RpcError::Http {
                status: 401,
                method: "getblockcount"
            }
        ),
        "{err}"
    );
}

#[tokio::test]
async fn maps_garbage_body_to_decode_error() {
    let mock = spawn_mock(Box::new(|_, _| ok(r#""not a number""#))).await;
    let err = client(&mock).getblockcount().await.expect_err("must fail");
    assert!(matches!(err, RpcError::Decode { .. }), "{err}");
}

#[tokio::test]
async fn times_out_slow_calls_without_retrying() {
    let mock = spawn_mock(Box::new(|_, _| Reply::Hang)).await;
    let mut config = RpcConfig::new(&mock.url, "u", "p");
    config.timeout = Duration::from_millis(100);
    let err = RpcClient::new(config)
        .expect("client")
        .getblockcount()
        .await
        .expect_err("must fail");
    assert!(matches!(err, RpcError::Timeout { .. }), "{err}");
    assert_eq!(mock.seen.lock().len(), 1);
}

#[tokio::test]
async fn retries_once_after_connection_abort() {
    let mock = spawn_mock(Box::new(
        |attempt, _| if attempt == 0 { Reply::Abort } else { ok("7") },
    ))
    .await;
    assert_eq!(
        client(&mock).getblockcount().await.expect("retry succeeds"),
        7
    );
    assert_eq!(mock.seen.lock().len(), 2);
}

#[tokio::test]
async fn gives_up_after_second_connection_failure() {
    let mock = spawn_mock(Box::new(|_, _| Reply::Abort)).await;
    let err = client(&mock).getblockcount().await.expect_err("must fail");
    assert!(matches!(err, RpcError::Transport { .. }), "{err}");
    assert_eq!(mock.seen.lock().len(), 2);
}

#[tokio::test]
async fn reports_transport_error_when_server_is_down() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    drop(listener);
    let err = RpcClient::new(RpcConfig::new(url, "u", "p"))
        .expect("client")
        .getblockcount()
        .await
        .expect_err("down");
    assert!(matches!(err, RpcError::Transport { .. }), "{err}");
}

#[tokio::test]
async fn caps_concurrent_calls_at_max_concurrent() {
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let (active_h, peak_h) = (active.clone(), peak.clone());
    let mock = spawn_mock(Box::new(move |_, _| {
        let now = active_h.fetch_add(1, Ordering::SeqCst) + 1;
        peak_h.fetch_max(now, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(30));
        active_h.fetch_sub(1, Ordering::SeqCst);
        ok("1")
    }))
    .await;
    let mut config = RpcConfig::new(&mock.url, "u", "p");
    config.max_concurrent = 2;
    let rpc = RpcClient::new(config).expect("client");
    let calls: Vec<_> = (0..6)
        .map(|_| {
            tokio::spawn({
                let rpc = rpc.clone();
                async move { rpc.getblockcount().await }
            })
        })
        .collect();
    for call in calls {
        call.await.expect("join").expect("call");
    }
    assert!(peak.load(Ordering::SeqCst) <= 2);
}

#[test]
fn rejects_bad_config() {
    assert!(matches!(
        RpcClient::new(RpcConfig::new("not a url", "u", "p")),
        Err(RpcConfigError::InvalidUrl { .. })
    ));
    assert!(matches!(
        RpcClient::new(RpcConfig::new("https://h:1", "u", "p")),
        Err(RpcConfigError::UnsupportedScheme { .. })
    ));
    let mut config = RpcConfig::new("http://h:1", "u", "p");
    config.max_concurrent = 0;
    assert!(matches!(
        RpcClient::new(config),
        Err(RpcConfigError::ZeroConcurrency)
    ));
}

#[test]
fn config_debug_hides_password() {
    let text = format!("{:?}", RpcConfig::new("http://h:1", "u", "hunter2"));
    assert!(!text.contains("hunter2"));
}

#[test]
fn converts_btc_to_sats_exactly() {
    assert_eq!(btc_to_sats(0.0), Some(0));
    assert_eq!(btc_to_sats(0.000_000_01), Some(1));
    assert_eq!(btc_to_sats(0.99), Some(99_000_000));
    assert_eq!(btc_to_sats(20999999.9769), Some(2_099_999_997_690_000));
    assert_eq!(btc_to_sats(21000000.0), Some(2_100_000_000_000_000));
}

#[test]
fn rejects_invalid_btc_amounts() {
    assert_eq!(btc_to_sats(-0.1), None);
    assert_eq!(btc_to_sats(f64::NAN), None);
    assert_eq!(btc_to_sats(f64::INFINITY), None);
    assert_eq!(btc_to_sats(21000000.00000001), None);
}

#[test]
fn parses_amount_text_at_supply_edge_to_exact_sats() {
    #[derive(Deserialize)]
    struct Amount(#[serde(deserialize_with = "serde_helpers::sats")] u64);
    for (text, sats) in [
        ("0.00000001", 1u64),
        ("20999999.97690000", 2_099_999_997_690_000),
        ("0.1", 10_000_000),
        ("1.23456789", 123_456_789),
    ] {
        let parsed: Amount = serde_json::from_str(text).expect("parse");
        assert_eq!(parsed.0, sats, "{text}");
    }
}

const TX_JSON: &str = r#"{
 "txid":"a1075db55d416d3ca199f55b6084e2115b9345e16c5cf302fc80e9d5fbf5d48d",
 "hash":"a1075db55d416d3ca199f55b6084e2115b9345e16c5cf302fc80e9d5fbf5d48d",
 "version":1,"size":159,"vsize":159,"weight":636,"locktime":0,
 "vin":[{"txid":"cd6e2d7e7f3b2f4a0d2b3c7e8f9a0b1c2d3e4f5061728394a5b6c7d8e9f0a1b2","vout":0,"scriptSig":{"asm":"x","hex":"00"},"sequence":4294967295,
   "prevout":{"generated":false,"height":57000,"value":9.9900,"scriptPubKey":{"asm":"x","hex":"76a914aa88ac","type":"pubkeyhash"}}}],
 "vout":[{"value":0.00000001,"n":0,"scriptPubKey":{"asm":"","hex":"51","type":"x"}}],
 "fee":0.99,"blockhash":"00000000152340ca42227603908689183edc47355204e7aca59383b0aaac1fd8","blocktime":1,"confirmations":9,"hex":"00"}"#;

#[tokio::test]
async fn decodes_getrawtransaction_v2_shape() {
    let mock = spawn_mock(Box::new(|_, _| ok(TX_JSON))).await;
    let txid = Txid::from_str(PIZZA_TXID).expect("txid");
    let tx = client(&mock)
        .getrawtransaction_v2(&txid, None)
        .await
        .expect("call");
    assert_eq!(tx.fee, Some(99_000_000));
    assert_eq!(
        tx.vin[0].prevout.as_ref().map(|p| p.value),
        Some(999_000_000)
    );
    assert_eq!(
        tx.vin[0]
            .prevout
            .as_ref()
            .map(|p| p.script_pubkey.as_slice()),
        Some(&[0x76, 0xa9, 0x14, 0xaa, 0x88, 0xac][..])
    );
    assert_eq!(tx.vout[0].value, 1);
    assert_eq!(tx.blocktime, Some(1));
    assert!(tx.vin[0].coinbase.is_none());
}

#[tokio::test]
async fn decodes_block_v3_with_coinbase_input() {
    let coinbase_tx = r#"{"txid":"a1075db55d416d3ca199f55b6084e2115b9345e16c5cf302fc80e9d5fbf5d48d","hash":"a1075db55d416d3ca199f55b6084e2115b9345e16c5cf302fc80e9d5fbf5d48d","version":2,"size":1,"vsize":1,"weight":4,"locktime":0,"vin":[{"coinbase":"03abcdef","sequence":4294967295}],"vout":[],"hex":"00"}"#;
    let block =
        format!(r#"{{"hash":"{PIZZA_BLOCK}","height":5,"time":9,"nTx":1,"tx":[{coinbase_tx}]}}"#);
    let mock = spawn_mock(Box::new(move |_, _| ok(&block))).await;
    let hash = BlockHash::from_str(PIZZA_BLOCK).expect("hash");
    let parsed = client(&mock).getblock_v3(&hash).await.expect("call");
    assert_eq!(
        parsed.tx[0].vin[0].coinbase.as_deref(),
        Some(&[3, 0xab, 0xcd, 0xef][..])
    );
    assert_eq!(parsed.tx[0].fee, None);
    assert_eq!(parsed.height, 5);
}

#[tokio::test]
async fn getblock_raw_decodes_large_hex() {
    let hex = "ab".repeat(1_000_000);
    let mock = spawn_mock(Box::new(move |_, _| ok(&format!("\"{hex}\"")))).await;
    let hash = BlockHash::from_str(PIZZA_BLOCK).expect("hash");
    let raw = client(&mock).getblock_raw(&hash).await.expect("call");
    assert_eq!(raw.len(), 1_000_000);
    assert!(raw.iter().all(|b| *b == 0xab));
}

#[tokio::test]
async fn getblockstats_maps_core_fields_and_requests_subset() {
    let stats = r#"{"totalfee":1500,"subsidy":5000000000,"avgfeerate":12,"feerate_percentiles":[1,2,3,4,5],"minfeerate":1,"maxfeerate":99,"total_out":777,"ins":3,"outs":4,"height":1}"#;
    let mock = spawn_mock(Box::new(move |_, _| ok(stats))).await;
    let hash = BlockHash::from_str(PIZZA_BLOCK).expect("hash");
    let parsed = client(&mock).getblockstats(&hash).await.expect("call");
    assert_eq!(
        (parsed.fees, parsed.inputs, parsed.outputs, parsed.total_out),
        (1500, 3, 4, 777)
    );
    assert_eq!(parsed.fee_rate_percentiles, [1.0, 2.0, 3.0, 4.0, 5.0]);
    assert_eq!(
        mock.seen.lock()[0].body["params"][1]
            .as_array()
            .map(Vec::len),
        Some(9)
    );
}

#[tokio::test]
async fn gettxout_returns_none_for_null_result() {
    let mock = spawn_mock(Box::new(|_, _| ok("null"))).await;
    let txid = Txid::from_str(PIZZA_TXID).expect("txid");
    assert!(client(&mock)
        .gettxout(&txid, 0)
        .await
        .expect("call")
        .is_none());
}

#[tokio::test]
async fn gettxout_confirmed_passes_include_mempool_false_and_decodes_output() {
    let body = format!(
        r#"{{"bestblock":"{PIZZA_BLOCK}","confirmations":7,"value":0.00001000,"scriptPubKey":{{"hex":"0014{}"}},"coinbase":false}}"#,
        "11".repeat(20)
    );
    let mock = spawn_mock(Box::new(move |_, _| ok(&body))).await;
    let txid = Txid::from_str(PIZZA_TXID).expect("txid");
    let out = client(&mock)
        .gettxout_confirmed(&txid, 3)
        .await
        .expect("call")
        .expect("unspent output");
    assert_eq!((out.value, out.confirmations), (1_000, 7));
    let seen = mock.seen.lock();
    assert_eq!(seen[0].body["method"], "gettxout");
    assert_eq!(seen[0].body["params"][1], 3);
    assert_eq!(seen[0].body["params"][2], false);
}

#[tokio::test]
async fn gettxout_confirmed_returns_none_for_null_result() {
    let mock = spawn_mock(Box::new(|_, _| ok("null"))).await;
    let txid = Txid::from_str(PIZZA_TXID).expect("txid");
    assert!(client(&mock)
        .gettxout_confirmed(&txid, 0)
        .await
        .expect("call")
        .is_none());
}

#[tokio::test]
async fn decodes_verbose_mempool_and_txid_list() {
    let entry = r#"{"vsize":141,"weight":564,"fees":{"base":0.00001410,"modified":0.00001410,"ancestor":0.00001410,"descendant":0.00001410},"time":1700000000,"height":900000,"descendantcount":1,"descendantsize":141,"ancestorcount":1,"ancestorsize":141,"wtxid":"x","depends":[],"spentby":[],"bip125-replaceable":true,"unbroadcast":false}"#;
    let body = format!(r#"{{"{PIZZA_TXID}":{entry}}}"#);
    let mock = spawn_mock(Box::new(move |_, _| ok(&body))).await;
    let map = client(&mock).getrawmempool_verbose().await.expect("call");
    let parsed = map.values().next().expect("one entry");
    assert_eq!(parsed.fees.base, 1410);
    assert_eq!(parsed.bip125_replaceable, Some(true));

    let ids = spawn_mock(Box::new(|_, _| ok(&format!(r#"["{PIZZA_TXID}"]"#)))).await;
    assert_eq!(
        client(&ids)
            .getrawmempool_txids()
            .await
            .expect("call")
            .len(),
        1
    );
}

#[tokio::test]
async fn decodes_chain_info_and_header() {
    let info = format!(
        r#"{{"chain":"main","blocks":5,"headers":6,"bestblockhash":"{PIZZA_BLOCK}","difficulty":1.5,"verificationprogress":0.99,"initialblockdownload":false,"pruned":false,"size_on_disk":1}}"#
    );
    let mock = spawn_mock(Box::new(move |_, _| ok(&info))).await;
    let parsed = client(&mock).getblockchaininfo().await.expect("call");
    assert_eq!(
        (parsed.blocks, parsed.headers, parsed.chain.as_str()),
        (5, 6, "main")
    );
}

#[test]
fn reserved_interactive_cannot_exceed_max_concurrent() {
    let mut cfg = RpcConfig::new("http://h:1", "u", "p");
    cfg.max_concurrent = 4;
    cfg.reserved_interactive = 4;
    assert!(matches!(
        RpcClient::new(cfg),
        Err(RpcConfigError::ReservedTooLarge {
            reserved: 4,
            max: 4
        })
    ));
    // One slot below the cap is accepted.
    let mut cfg = RpcConfig::new("http://h:1", "u", "p");
    cfg.max_concurrent = 4;
    cfg.reserved_interactive = 3;
    RpcClient::new(cfg).expect("reserved below max is accepted");
    assert_eq!(
        RpcConfig::new("http://h:1", "u", "p").reserved_interactive,
        1
    );
}

#[tokio::test]
async fn background_call_holds_both_permits_and_releases_after_retry() {
    let mock = spawn_mock(Box::new(move |attempt, req| {
        if req.body.get("method").and_then(|v| v.as_str()) == Some("slow") && attempt == 0 {
            Reply::Abort
        } else {
            std::thread::sleep(Duration::from_millis(50));
            ok("1")
        }
    }))
    .await;

    let mut config = RpcConfig::new(&mock.url, "u", "p");
    config.max_concurrent = 2;
    config.reserved_interactive = 1;
    let rpc = RpcClient::new(config).expect("client");

    let bg = {
        let rpc = rpc.clone();
        tokio::spawn(in_lane(Lane::Background, async move {
            rpc.call::<_, u64>("slow", ()).await
        }))
    };

    // An interactive call must not queue behind the background call.
    let asked = Instant::now();
    rpc.call::<_, u64>("fast", ())
        .await
        .expect("interactive call");
    assert!(asked.elapsed() < Duration::from_millis(200));

    assert_eq!(bg.await.expect("join").expect("background call"), 1);

    // Both permits were released: a new background call acquires at once.
    let rpc2 = rpc.clone();
    let bg2 = tokio::spawn(in_lane(Lane::Background, async move {
        rpc2.call::<_, u64>("slow", ()).await
    }));
    let _ = tokio::time::timeout(Duration::from_secs(5), bg2)
        .await
        .expect("background call did not time out (both permits should be released)")
        .expect("background call 2");
}

#[tokio::test]
async fn one_getrawtransaction_reply_gives_the_transaction_and_its_prevouts() {
    let mock = spawn_mock(Box::new(|_, _| ok(TX_JSON))).await;
    let txid = Txid::from_str(PIZZA_TXID).expect("txid");
    let tx = client(&mock)
        .getrawtransaction_spends(&txid, None)
        .await
        .expect("call");
    assert_eq!(tx.hex, Some(vec![0x00]));
    assert_eq!(
        tx.vin[0].prevout.as_ref().map(|p| p.value),
        Some(999_000_000)
    );
}

/// Whether the first poll of decoding an answer of `padding` bytes and more already finishes it.
async fn answer_is_decoded_in_one_poll(padding: usize) -> bool {
    let text = "x".repeat(padding);
    let payload = Bytes::from(serde_json::json!({ "result": text }).to_string());
    let mut decoding = std::pin::pin!(decode::<String>("test", StatusCode::OK, payload));
    let first = std::future::poll_fn(|cx| std::task::Poll::Ready(decoding.as_mut().poll(cx))).await;
    let (in_one_poll, answer) = match first {
        std::task::Poll::Ready(answer) => (true, answer),
        std::task::Poll::Pending => (false, decoding.await),
    };
    assert_eq!(answer.expect("answer"), text);
    in_one_poll
}

#[tokio::test]
async fn a_large_answer_is_decoded_off_the_async_worker() {
    assert!(!answer_is_decoded_in_one_poll(INLINE_DECODE_MAX).await);
    assert!(answer_is_decoded_in_one_poll(10).await);
}

#[tokio::test]
async fn a_large_malformed_answer_is_a_decode_error() {
    let payload = Bytes::from("[".repeat(INLINE_DECODE_MAX + 1));
    let err = decode::<String>("test", StatusCode::OK, payload)
        .await
        .expect_err("malformed");
    assert!(matches!(err, RpcError::Decode { method: "test", .. }));
}
