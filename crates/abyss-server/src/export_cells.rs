//! One writer for CSV cells and one for NDJSON lines.

use abyss_core::ExplorerError;
use serde::Serialize;
use std::fmt::Write as _;

const SECONDS_PER_DAY: i64 = 86_400;
/// First characters that make a spreadsheet read a cell as a formula.
const FORMULA_STARTS: [char; 6] = ['=', '+', '-', '@', '\t', '\r'];
/// Characters that need a quoted field (RFC 4180).
const QUOTED: [char; 4] = [',', '"', '\r', '\n'];

/// `time` (unix seconds) as `YYYY-MM-DDTHH:MM:SSZ`.
pub(crate) fn iso8601(time: u64) -> String {
    let time = i64::try_from(time).unwrap_or(i64::MAX);
    let (days, rest) = (time / SECONDS_PER_DAY, time % SECONDS_PER_DAY);
    // Days since 1970-01-01 to the civil date, over 400-year eras starting on 1 March.
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let of_era = shifted % 146_097;
    let year_of_era = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let from_march = (5 * of_year + 2) / 153;
    let day = of_year - (153 * from_march + 2) / 5 + 1;
    let month = if from_march < 10 {
        from_march + 3
    } else {
        from_march - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let (hour, minute, second) = (rest / 3_600, rest / 60 % 60, rest % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// One CSV record being written.
#[derive(Default)]
pub(crate) struct Row {
    line: String,
    cells: usize,
}

impl Row {
    fn next(&mut self) -> &mut String {
        if self.cells > 0 {
            self.line.push(',');
        }
        self.cells += 1;
        &mut self.line
    }

    /// A number, boolean or hash: written as it is.
    pub(crate) fn value(mut self, value: impl std::fmt::Display) -> Self {
        // Writing to a `String` cannot fail.
        let _ = write!(self.next(), "{value}");
        self
    }

    /// An unknown value is an empty field.
    pub(crate) fn optional(mut self, value: Option<impl std::fmt::Display>) -> Self {
        match value {
            Some(value) => self.value(value),
            None => {
                self.next();
                self
            }
        }
    }

    /// A float spelled exactly as in the JSON answers.
    pub(crate) fn float(self, value: Option<f64>) -> Self {
        self.optional(value.and_then(|v| serde_json::to_string(&v).ok()))
    }

    /// Text from outside (a label or pool name): quoted as needed, and behind an apostrophe when
    /// a spreadsheet would run it.
    pub(crate) fn text(mut self, text: &str) -> Self {
        let guard = if text.starts_with(FORMULA_STARTS) {
            "'"
        } else {
            ""
        };
        let line = self.next();
        if text.contains(QUOTED) {
            let doubled = text.replace('"', "\"\"");
            let _ = write!(line, "\"{guard}{doubled}\"");
        } else {
            let _ = write!(line, "{guard}{text}");
        }
        self
    }

    /// Unix seconds and the same instant as ISO 8601 UTC: two cells.
    pub(crate) fn time(self, time: Option<u64>) -> Self {
        self.optional(time).optional(time.map(iso8601))
    }

    /// The finished record with its CRLF.
    pub(crate) fn end(mut self) -> String {
        self.line.push_str("\r\n");
        self.line
    }
}

/// `value` as one NDJSON line, spelled as in the JSON answers.
pub(crate) fn ndjson_line(value: &impl Serialize) -> Result<Vec<u8>, ExplorerError> {
    let mut line = serde_json::to_vec(value)
        .map_err(|e| ExplorerError::Upstream(format!("failed to serialize a row: {e}")))?;
    line.push(b'\n');
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_instants_as_iso_8601() {
        let cases = [
            (0, "1970-01-01T00:00:00Z"),
            (951_827_696, "2000-02-29T12:34:56Z"),
            (1_700_000_000, "2023-11-14T22:13:20Z"),
            (4_102_444_799, "2099-12-31T23:59:59Z"),
            (4_102_444_800, "2100-01-01T00:00:00Z"),
        ];
        for (time, text) in cases {
            assert_eq!(iso8601(time), text);
        }
    }

    #[test]
    fn neutralises_every_formula_start_in_text_only() {
        for start in ["=", "+", "-", "@", "\t", "\r"] {
            let cell = Row::default().text(&format!("{start}SUM(A1)")).end();
            assert!(cell.trim_start_matches('"').starts_with('\''), "{cell:?}");
        }
        assert_eq!(Row::default().value(-5).end(), "-5\r\n");
        assert_eq!(Row::default().text("a=b").end(), "a=b\r\n");
    }

    #[test]
    fn quotes_commas_quotes_and_line_breaks() {
        let row = Row::default().text("a,b").text("say \"hi\"").text("x\ny");
        assert_eq!(row.end(), "\"a,b\",\"say \"\"hi\"\"\",\"x\ny\"\r\n");
        let formula = Row::default().text("=HYPERLINK(\"x\",1)").end();
        assert_eq!(formula, "\"'=HYPERLINK(\"\"x\"\",1)\"\r\n");
    }

    #[test]
    fn leaves_unknown_values_and_times_empty() {
        let row = Row::default().optional(None::<u32>).time(None).float(None);
        assert_eq!(row.value(true).end(), ",,,,true\r\n");
    }

    #[test]
    fn spells_floats_as_json_does() {
        let row = Row::default().float(Some(1.5e14)).float(Some(2.0));
        assert_eq!(row.end(), "150000000000000.0,2.0\r\n");
    }
}
