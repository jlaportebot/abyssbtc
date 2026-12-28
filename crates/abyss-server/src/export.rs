//! CSV writers for the export endpoints.
//!
//! Pure (no I/O): they turn in-memory rows into RFC 4180 bodies with CRLF
//! line endings, a header row and empty fields for unknown values.

use abyss_core::api::{AddressTx, HistoryPoint, MempoolHistory, TxSummary, Utxo};
use abyss_core::fee::round_rate;
use abyss_core::unconfirmed::{ReplacementEvent, TxVersion, VersionState};
use abyss_core::Freshness;
use std::fmt::Write as _;

/// Rows beyond this count are dropped from an address-history export.
pub(crate) const MAX_EXPORT_ROWS: usize = 100_000;
/// Rows fetched per explorer page while collecting an export.
pub(crate) const EXPORT_PAGE_SIZE: u32 = 100;

/// `GET /api/address/:addr/txs.csv`: `txid,height,time,delta_sats`.
pub(crate) fn address_txs_csv(rows: &[AddressTx]) -> Vec<u8> {
    let mut out = String::with_capacity(rows.len() * 54);
    write_line(&mut out, "txid,height,time,delta_sats");
    for row in rows {
        put(&mut out, row.txid);
        out.push(',');
        put_opt(&mut out, row.height);
        out.push(',');
        put_opt(&mut out, row.time);
        out.push(',');
        put(&mut out, row.delta);
        out.push_str("\r\n");
    }
    out.into_bytes()
}

/// `GET /api/address/:addr/utxos.csv`: `txid,vout,value_sats,height`.
pub(crate) fn utxos_csv(rows: &[Utxo]) -> Vec<u8> {
    let mut out = String::with_capacity(rows.len() * 44);
    write_line(&mut out, "txid,vout,value_sats,height");
    for row in rows {
        put(&mut out, row.txid);
        out.push(',');
        put(&mut out, row.vout);
        out.push(',');
        put(&mut out, row.value);
        out.push(',');
        put_opt(&mut out, row.height);
        out.push_str("\r\n");
    }
    out.into_bytes()
}

/// `GET /api/block/:id/txs.csv`:
/// `index,txid,fee_sats,vsize,fee_rate,value_out_sats,n_in,n_out,coinbase`.
/// `first_index` is the block position of `rows[0]`.
pub(crate) fn block_txs_csv(rows: &[TxSummary], first_index: u32) -> Vec<u8> {
    let mut out = String::with_capacity(rows.len() * 72);
    write_line(
        &mut out,
        "index,txid,fee_sats,vsize,fee_rate,value_out_sats,n_in,n_out,coinbase",
    );
    let mut index = first_index;
    for row in rows {
        put(&mut out, index);
        index = index.saturating_add(1);
        out.push(',');
        put(&mut out, row.txid);
        out.push(',');
        put_opt(&mut out, row.fee);
        out.push(',');
        put(&mut out, row.vsize);
        out.push(',');
        put_fee_rate(&mut out, row.fee_rate);
        out.push(',');
        put(&mut out, row.value_out);
        out.push(',');
        put(&mut out, row.n_in);
        out.push(',');
        put(&mut out, row.n_out);
        out.push(',');
        put(&mut out, row.coinbase);
        out.push_str("\r\n");
    }
    out.into_bytes()
}

/// Return the more restrictive of two freshness guarantees.
pub(crate) fn most_restrictive(a: Freshness, b: Freshness) -> Freshness {
    match (a, b) {
        (Freshness::Immutable, x) | (x, Freshness::Immutable) => x,
        (Freshness::UntilNextBlock, x) | (x, Freshness::UntilNextBlock) => x,
        (Freshness::MaxAge(x), Freshness::MaxAge(y)) => Freshness::MaxAge(x.min(y)),
    }
}

/// Append `value`'s rendering to `out`. Writes to a `String` cannot fail.
fn put(out: &mut String, value: impl std::fmt::Display) {
    let _ = write!(out, "{value}");
}

/// Append an optional field: empty when `None`, the value when `Some`.
fn put_opt<T: std::fmt::Display>(out: &mut String, value: Option<T>) {
    if let Some(value) = value {
        put(out, value);
    }
}

/// Append a fee rate, or an empty field: two decimals, and below 1 sat/vB the served digits.
fn put_fee_rate(out: &mut String, rate: Option<f64>) {
    match rate {
        Some(rate) if rate > 0.0 && rate < 1.0 => put(out, round_rate(rate)),
        Some(rate) => put(out, format_args!("{rate:.2}")),
        None => {}
    }
}

/// Append `text` followed by a CRLF line ending.
fn write_line(out: &mut String, text: &str) {
    out.push_str(text);
    out.push_str("\r\n");
}

/// One row per replacement: the old version, the new one, and what the new one is now.
pub(crate) fn replacements_csv(rows: &[ReplacementEvent]) -> Vec<u8> {
    let mut out = String::from(
        "at,old_txid,old_fee,old_vsize,old_fee_rate,old_value_out,evicted_with,\
         new_txid,new_fee,new_vsize,new_fee_rate,new_value_out,new_state\r\n",
    );
    for row in rows {
        put(&mut out, format_args!("{},", row.at));
        put_version(&mut out, &row.old);
        put_opt(&mut out, row.old.evicted_with);
        out.push(',');
        put_version(&mut out, &row.new);
        write_line(&mut out, state_name(row.new.state));
    }
    out.into_bytes()
}

/// The columns both sides of a replacement have, each followed by a comma.
fn put_version(out: &mut String, version: &TxVersion) {
    put(out, format_args!("{},", version.txid));
    put_opt(out, version.fee);
    put(out, format_args!(",{},", version.vsize));
    put_fee_rate(out, version.fee_rate);
    put(out, format_args!(",{},", version.value_out));
}

fn state_name(state: VersionState) -> &'static str {
    match state {
        VersionState::Pool => "pool",
        VersionState::Replaced => "replaced",
        VersionState::Mined => "mined",
        VersionState::Gone => "gone",
    }
}

/// One column per field of a history point, one per fee-rate band.
pub(crate) fn history_csv(history: &MempoolHistory) -> Vec<u8> {
    let bands: Vec<String> = std::iter::once(0.0)
        .chain(history.bands.iter().copied())
        .map(|bound| format!("vsize_{bound}"))
        .collect();
    let mut out = format!(
        "time,count,vsize,total_fee,min_fee_rate,fastest,half_hour,hour,{}\r\n",
        bands.join(",")
    );
    for point in &history.points {
        history_line(&mut out, point);
    }
    out.into_bytes()
}

fn history_line(out: &mut String, point: &HistoryPoint) {
    let HistoryPoint(time, count, vsize, fee, min, fastest, half_hour, hour, bands) = point;
    put(
        out,
        format_args!("{time},{count},{vsize},{fee},{min},{fastest},{half_hour},{hour}"),
    );
    for band in bands {
        put(out, format_args!(",{band}"));
    }
    out.push_str("\r\n");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;
    use std::time::Duration;

    fn txid() -> abyss_core::Txid {
        abyss_core::Txid::from_str(
            "001122334455667788990011223344556677889900112233445566778899aabb",
        )
        .expect("valid txid")
    }

    #[test]
    fn address_txs_csv_renders_every_column() {
        let rows = vec![
            AddressTx {
                txid: txid(),
                height: Some(100),
                time: Some(1_700_000_000),
                delta: -500,
            },
            AddressTx {
                txid: txid(),
                height: None,
                time: None,
                delta: 0,
            },
        ];
        let text = String::from_utf8(address_txs_csv(&rows)).expect("utf8");
        assert_eq!(
            text,
            "txid,height,time,delta_sats\r\n\
             001122334455667788990011223344556677889900112233445566778899aabb,100,1700000000,-500\r\n\
             001122334455667788990011223344556677889900112233445566778899aabb,,,0\r\n"
        );
    }

    #[test]
    fn utxos_csv_renders_every_column() {
        let rows = vec![
            Utxo {
                txid: txid(),
                vout: 3,
                value: 12_500,
                height: Some(42),
            },
            Utxo {
                txid: txid(),
                vout: 0,
                value: 7,
                height: None,
            },
        ];
        let text = String::from_utf8(utxos_csv(&rows)).expect("utf8");
        assert_eq!(
            text,
            "txid,vout,value_sats,height\r\n\
             001122334455667788990011223344556677889900112233445566778899aabb,3,12500,42\r\n\
             001122334455667788990011223344556677889900112233445566778899aabb,0,7,\r\n"
        );
    }

    #[test]
    fn block_txs_csv_numbers_rows_from_first_index() {
        let rows = vec![
            TxSummary {
                txid: txid(),
                fee: Some(2310),
                vsize: 141,
                fee_rate: Some(16.38),
                value_out: 100_000,
                n_in: 1,
                n_out: 2,
                coinbase: false,
            },
            TxSummary {
                txid: txid(),
                fee: None,
                vsize: 200,
                fee_rate: None,
                value_out: 0,
                n_in: 0,
                n_out: 1,
                coinbase: true,
            },
        ];
        let text = String::from_utf8(block_txs_csv(&rows, 50)).expect("utf8");
        assert_eq!(
            text,
            "index,txid,fee_sats,vsize,fee_rate,value_out_sats,n_in,n_out,coinbase\r\n\
             50,001122334455667788990011223344556677889900112233445566778899aabb,2310,141,16.38,100000,1,2,false\r\n\
             51,001122334455667788990011223344556677889900112233445566778899aabb,,200,,0,0,1,true\r\n"
        );
    }

    #[test]
    fn a_fee_rate_below_one_keeps_its_digits_in_a_csv() {
        let written = |rate| {
            let mut out = String::new();
            put_fee_rate(&mut out, Some(rate));
            out
        };
        assert_eq!(written(0.0123), "0.0123");
        assert_eq!(written(0.004), "0.004");
        assert_eq!(written(2.0), "2.00");
        assert_eq!(written(0.0), "0.00");
    }

    #[test]
    fn empty_export_still_emits_a_header_row() {
        let text = String::from_utf8(address_txs_csv(&[])).expect("utf8");
        assert_eq!(text, "txid,height,time,delta_sats\r\n");
    }

    #[test]
    fn most_restrictive_picks_the_shortest_guarantee() {
        assert_eq!(
            most_restrictive(Freshness::Immutable, Freshness::UntilNextBlock),
            Freshness::UntilNextBlock
        );
        assert_eq!(
            most_restrictive(
                Freshness::MaxAge(Duration::from_secs(10)),
                Freshness::MaxAge(Duration::from_secs(3))
            ),
            Freshness::MaxAge(Duration::from_secs(3))
        );
        assert_eq!(
            most_restrictive(Freshness::UntilNextBlock, Freshness::Immutable),
            Freshness::UntilNextBlock
        );
    }
}
