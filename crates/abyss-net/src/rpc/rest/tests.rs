use super::*;
use crate::rpc::tests::{spawn_mock, Reply};
use crate::rpc::RpcConfig;
use crate::{in_lane, Lane};
use proptest::prelude::*;
use std::str::FromStr;

const PIZZA_BLOCK: &str = "00000000152340ca42227603908689183edc47355204e7aca59383b0aaac1fd8";
const MAX_SATS: u64 = 2_100_000_000_000_000;

fn compact(out: &mut Vec<u8>, n: u64) {
    match n {
        0..=0xfc => out.push(n as u8),
        0xfd..=0xffff => {
            out.push(0xfd);
            out.extend((n as u16).to_le_bytes());
        }
        0x1_0000..=0xffff_ffff => {
            out.push(0xfe);
            out.extend((n as u32).to_le_bytes());
        }
        _ => {
            out.push(0xff);
            out.extend(n.to_le_bytes());
        }
    }
}

/// The encoding of Core's `SerializeBlockUndo`.
fn encode(spent: &SpentOutputs) -> Vec<u8> {
    let mut out = Vec::new();
    compact(&mut out, spent.len() as u64);
    for tx in spent {
        compact(&mut out, tx.len() as u64);
        for output in tx {
            out.extend(output.value.to_le_bytes());
            compact(&mut out, output.script_pubkey.len() as u64);
            out.extend(&output.script_pubkey);
        }
    }
    out
}

fn output(value: u64, len: usize) -> SpentOutput {
    SpentOutput {
        value,
        script_pubkey: vec![0x51; len],
    }
}

fn example() -> SpentOutputs {
    vec![
        Vec::new(),
        vec![output(5_000_000_000, 22), output(0, 0)],
        vec![output(546, 300)],
    ]
}

#[test]
fn reads_the_example_back() {
    assert_eq!(decode_spent_outputs(&encode(&example())), Ok(example()));
}

#[test]
fn reads_the_answer_for_a_block_of_one_transaction() {
    assert_eq!(decode_spent_outputs(&[1, 0]), Ok(vec![Vec::new()]));
}

#[test]
fn every_cut_of_an_answer_is_an_error() {
    let bytes = encode(&example());
    for len in 0..bytes.len() {
        assert!(decode_spent_outputs(&bytes[..len]).is_err(), "cut at {len}");
    }
}

#[test]
fn refuses_trailing_bytes() {
    let mut bytes = encode(&example());
    bytes.push(0);
    assert_eq!(
        decode_spent_outputs(&bytes),
        Err(SpentDecodeError::TrailingBytes(1))
    );
}

#[test]
fn refuses_counts_larger_than_the_answer_without_allocating_them() {
    let huge = [0xff; 9];
    for prefix in [&[][..], &[1][..]] {
        let bytes = [prefix, &huge[..]].concat();
        let found = decode_spent_outputs(&bytes);
        assert_eq!(found, Err(SpentDecodeError::CountTooLarge(u64::MAX)));
    }
    // A script length beyond the end.
    let script = [&[1, 1][..], &[0; 8], &huge].concat();
    let found = decode_spent_outputs(&script);
    assert_eq!(found, Err(SpentDecodeError::CountTooLarge(u64::MAX)));
}

#[test]
fn refuses_values_outside_the_money_supply() {
    for value in [-1_i64, MAX_SATS as i64 + 1] {
        let bytes = [&[1, 1][..], &value.to_le_bytes(), &[0]].concat();
        assert_eq!(
            decode_spent_outputs(&bytes),
            Err(SpentDecodeError::Value(value))
        );
    }
}

#[test]
fn refuses_non_canonical_compact_sizes() {
    let cases = [
        (vec![0xfd, 0, 0], 0),
        (vec![0xfd, 0xfc, 0], 0xfc),
        (vec![0xfe, 0xff, 0xff, 0, 0], 0xffff),
        (vec![0xff, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0], 0xffff_ffff),
    ];
    for (raw, value) in cases {
        assert_eq!(
            decode_spent_outputs(&raw),
            Err(SpentDecodeError::NonCanonical(value))
        );
        let in_tx = [&[1][..], &raw].concat();
        assert_eq!(
            decode_spent_outputs(&in_tx),
            Err(SpentDecodeError::NonCanonical(value))
        );
    }
}

#[test]
fn decodes_many_entries_beyond_the_preallocation_cap() {
    let txs: SpentOutputs = vec![Vec::new(); MAX_PREALLOC + 100];
    assert_eq!(decode_spent_outputs(&encode(&txs)), Ok(txs));
    let many_outs: SpentOutputs = vec![Vec::new(), vec![output(0, 0); MAX_PREALLOC + 100]];
    assert_eq!(decode_spent_outputs(&encode(&many_outs)), Ok(many_outs));
}

fn any_spent() -> impl Strategy<Value = SpentOutputs> {
    let output = (0..=MAX_SATS, proptest::collection::vec(any::<u8>(), 0..300)).prop_map(
        |(value, script_pubkey)| SpentOutput {
            value,
            script_pubkey,
        },
    );
    proptest::collection::vec(proptest::collection::vec(output, 0..6), 0..6)
}

proptest! {
    #[test]
    fn what_is_encoded_is_decoded(spent in any_spent()) {
        prop_assert_eq!(decode_spent_outputs(&encode(&spent)), Ok(spent));
    }

    #[test]
    fn any_bytes_are_an_answer_or_an_error(bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
        let _ = decode_spent_outputs(&bytes);
    }
}

fn client(url: &str, timeout_ms: u64) -> RpcClient {
    let mut config = RpcConfig::new(url, "user", "pass");
    config.timeout = std::time::Duration::from_millis(timeout_ms);
    RpcClient::new(config).expect("client")
}

fn hash() -> BlockHash {
    BlockHash::from_str(PIZZA_BLOCK).expect("hash")
}

#[tokio::test]
async fn asks_the_rest_path_without_a_login() {
    let mock = spawn_mock(Box::new(|_, _| Reply::Bytes(200, encode(&example())))).await;
    let client = client(&mock.url, 5_000);
    let found = in_lane(Lane::Background, client.spent_outputs(&hash())).await;
    assert_eq!(found.expect("answer"), example());
    let seen = mock.seen.lock();
    assert_eq!(seen[0].path, format!("/rest/spenttxouts/{PIZZA_BLOCK}.bin"));
    assert_eq!(seen[0].auth, None);
}

#[tokio::test]
async fn a_node_without_rest_is_a_refusal() {
    for status in [404, 403] {
        let mock = spawn_mock(Box::new(move |_, _| Reply::Bytes(status, Vec::new()))).await;
        let failed = client(&mock.url, 5_000).spent_outputs(&hash()).await;
        let failed = failed.expect_err("refused");
        assert!(failed.is_rest_refusal(), "{failed}");
    }
}

#[tokio::test]
async fn other_failures_are_not_refusals() {
    for (status, body) in [(503, Vec::new()), (200, vec![9])] {
        let mock = spawn_mock(Box::new(move |_, _| Reply::Bytes(status, body.clone()))).await;
        let failed = client(&mock.url, 5_000).spent_outputs(&hash()).await;
        let failed = failed.expect_err("failed");
        assert!(!failed.is_rest_refusal(), "{failed}");
    }
}

#[tokio::test]
async fn a_dropped_connection_is_tried_once_more() {
    let mock = spawn_mock(Box::new(|attempt, _| match attempt {
        0 => Reply::Abort,
        _ => Reply::Bytes(200, vec![1, 0]),
    }))
    .await;
    let found = client(&mock.url, 5_000).spent_outputs(&hash()).await;
    assert_eq!(found.expect("retried"), vec![Vec::new()]);
}

#[tokio::test]
async fn a_hanging_node_times_out() {
    let mock = spawn_mock(Box::new(|_, _| Reply::Hang)).await;
    let failed = client(&mock.url, 100).spent_outputs(&hash()).await;
    assert!(
        matches!(failed, Err(RpcError::Timeout { .. })),
        "{failed:?}"
    );
}

/// The error of one call answered with `status` and `body`.
async fn answered_with(status: u16, body: String) -> RpcError {
    let mock = spawn_mock(Box::new(move |_, _| {
        Reply::Bytes(status, body.clone().into_bytes())
    }))
    .await;
    let failed = client(&mock.url, 5_000).spent_outputs(&hash()).await;
    failed.expect_err("failed")
}

#[tokio::test]
async fn a_404_about_one_block_is_no_refusal() {
    // The texts of Core's rest_spent_txouts.
    for text in ["not found", "undo not available"] {
        let failed = answered_with(404, format!("{PIZZA_BLOCK} {text}\r\n")).await;
        assert!(!failed.is_rest_refusal(), "{failed}");
        assert!(failed.to_string().contains(text), "{failed}");
    }
}

#[tokio::test]
async fn a_404_that_names_no_block_is_a_refusal() {
    for body in ["", "404 page not found", "not found"] {
        let failed = answered_with(404, body.to_owned()).await;
        assert!(failed.is_rest_refusal(), "{body:?}: {failed}");
    }
}

#[tokio::test]
async fn only_the_start_of_a_failed_answer_is_kept() {
    let failed = answered_with(500, "x".repeat(10_000)).await;
    assert!(failed.to_string().len() < 300, "{failed}");
    assert!(failed.to_string().contains("xxx"), "{failed}");
}
