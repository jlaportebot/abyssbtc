//! One label set and the label file parser.

use crate::csv::Fields;
use crate::MAX_ADDRESS_LEN;
use abyss_core::api::{LabelCategory, MAX_LABEL_ERRORS, MAX_LABEL_NAME_CHARS};
use abyss_core::script::script_of;
use std::borrow::Cow;

/// Longest piece of a file quoted in an error reason, in characters.
const MAX_QUOTED_CHARS: usize = 40;
/// The columns a header must name, in [`Columns`] order.
const REQUIRED: [&str; 3] = ["address", "name", "category"];
const COMMENT: char = '#';
const TITLE_KEY: &str = "title:";
const BYTE_ORDER_MARK: char = '\u{feff}';

/// One label set: a parsed label file or a built-in set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelSet {
    /// The set's name, which its labels carry as `source`.
    pub name: String,
    /// Human title (a file's `# title:` line).
    pub title: Option<String>,
    /// File it was read from; `None` for built-in sets.
    pub file: Option<String>,
    /// The valid lines, in file order.
    pub entries: Vec<LabelEntry>,
    /// Lines (or built-in entries) skipped as invalid.
    pub skipped: u32,
    /// The first [`MAX_LABEL_ERRORS`] reasons for skipping.
    pub errors: Vec<String>,
    /// Unix time the set was (re)loaded.
    pub loaded_at: u64,
}

/// One valid line of a set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelEntry {
    /// The address as the set wrote it.
    pub address: String,
    /// Its output script.
    pub script: Vec<u8>,
    /// Entity name.
    pub name: String,
    /// Entity kind.
    pub category: LabelCategory,
}

impl LabelSet {
    /// A built-in set (`file` None) from (address, name, category); invalid addresses are skipped
    /// and counted.
    pub fn builtin(
        name: &str,
        title: &str,
        entries: impl IntoIterator<Item = (String, String, LabelCategory)>,
        loaded_at: u64,
    ) -> Self {
        let mut set = Self::empty(name, None, loaded_at);
        set.title = Some(title.to_owned());
        for (address, name, category) in entries {
            match script_for(&address) {
                Some(script) => set.entries.push(LabelEntry {
                    address,
                    script,
                    name,
                    category,
                }),
                None => set.skipped = set.skipped.saturating_add(1),
            }
        }
        set
    }

    /// A set with nothing in it.
    pub(crate) fn empty(name: &str, file: Option<&str>, loaded_at: u64) -> Self {
        Self {
            name: name.to_owned(),
            title: None,
            file: file.map(str::to_owned),
            entries: Vec::new(),
            skipped: 0,
            errors: Vec::new(),
            loaded_at,
        }
    }

    fn skip(&mut self, line: usize, reason: &str) {
        self.skipped = self.skipped.saturating_add(1);
        if self.errors.len() < MAX_LABEL_ERRORS {
            self.errors.push(format!("line {line}: {reason}"));
        }
    }
}

/// Where the header put the required columns.
#[derive(Clone, Copy)]
struct Columns([usize; 3]);

impl Columns {
    /// The required columns of a header line, or `None` when one is missing.
    fn parse(header: &str) -> Option<Self> {
        let mut found = [None; REQUIRED.len()];
        for (index, field) in Fields::new(header).enumerate() {
            let field = field.ok()?;
            let column = REQUIRED.iter().position(|r| field.eq_ignore_ascii_case(r));
            if let Some(column) = column {
                found[column].get_or_insert(index);
            }
            if found.iter().all(Option::is_some) {
                break;
            }
        }
        let [address, name, category] = found;
        Some(Self([address?, name?, category?]))
    }

    /// The required fields of a data line, in [`REQUIRED`] order.
    fn pick<'a>(self, line: &'a str) -> Result<[Cow<'a, str>; 3], String> {
        let last = self.0.into_iter().max().unwrap_or_default();
        let mut picked: [Cow<'a, str>; 3] = Default::default();
        let mut count = 0;
        for (index, field) in Fields::new(line).take(last + 1).enumerate() {
            let field = field?;
            if let Some(column) = self.0.iter().position(|&c| c == index) {
                picked[column] = field;
            }
            count = index + 1;
        }
        if count <= last {
            return Err(format!("expected {} columns, found {count}", last + 1));
        }
        Ok(picked)
    }
}

/// The script of a mainnet address. Overlong text is refused before any decoding.
fn script_for(address: &str) -> Option<Vec<u8>> {
    if address.len() > MAX_ADDRESS_LEN {
        return None;
    }
    script_of(address).ok().map(|script| script.into_bytes())
}

/// `text` cut to what an error reason may quote.
fn excerpt(text: &str) -> Cow<'_, str> {
    match text.char_indices().nth(MAX_QUOTED_CHARS) {
        Some((end, _)) => Cow::Owned(format!("{}...", &text[..end])),
        None => Cow::Borrowed(text),
    }
}

fn parse_entry(columns: Columns, line: &str) -> Result<LabelEntry, String> {
    let [address, name, category] = columns.pick(line)?;
    let script = script_for(&address)
        .ok_or_else(|| format!("invalid mainnet address \"{}\"", excerpt(&address)))?;
    if name.trim().is_empty() {
        return Err("empty name".to_owned());
    }
    if name.chars().nth(MAX_LABEL_NAME_CHARS).is_some() {
        return Err(format!(
            "name longer than {MAX_LABEL_NAME_CHARS} characters"
        ));
    }
    let category = LabelCategory::parse(&category)
        .ok_or_else(|| format!("unknown category \"{}\"", excerpt(&category)))?;
    Ok(LabelEntry {
        address: address.into_owned(),
        script,
        name: name.into_owned(),
        category,
    })
}

/// The text of a `# title:` comment.
fn title_of(comment: &str) -> Option<&str> {
    let text = comment.strip_prefix(COMMENT)?.trim_start();
    let title = text.strip_prefix(TITLE_KEY)?.trim();
    (!title.is_empty()).then_some(title)
}

/// The physical lines that carry data (neither blank nor a comment), numbered from 1. Comments met
/// on the way are handed to `comment`.
fn data_lines<'a, F: FnMut(&'a str)>(
    text: &'a str,
    mut comment: F,
) -> impl Iterator<Item = (usize, &'a str)> {
    let lines = text.trim_start_matches(BYTE_ORDER_MARK).lines();
    (1..).zip(lines).filter(move |(_, line)| {
        let start = line.trim_start();
        if start.starts_with(COMMENT) {
            comment(start);
            return false;
        }
        !start.is_empty()
    })
}

/// Read the header, keeping the title found before it. A file without one gets its reason.
fn read_header(set: &mut LabelSet, text: &str) -> Option<(Columns, usize)> {
    let mut title = None;
    let header = data_lines(text, |c| title = title_of(c).or(title)).next();
    set.title = title.map(str::to_owned);
    let columns = header.and_then(|(number, line)| Some((Columns::parse(line)?, number)));
    if columns.is_none() {
        let number = header.map_or(1, |(number, _)| number);
        let reason = format!("line {number}: missing header (address,name,category)");
        set.errors.push(reason);
    }
    columns
}

/// Parse a label file (`docs/API.md` "Labels"). Never fails: bad lines are skipped, counted in
/// `skipped`, and the first [`MAX_LABEL_ERRORS`] reasons kept as `line N: <reason>` (N = 1-based
/// physical line).
pub fn parse_label_file(name: &str, file: Option<&str>, text: &str, loaded_at: u64) -> LabelSet {
    let mut set = LabelSet::empty(name, file, loaded_at);
    let Some((columns, header)) = read_header(&mut set, text) else {
        return set;
    };
    for (number, line) in data_lines(text, |_| {}).skip_while(|&(n, _)| n <= header) {
        match parse_entry(columns, line) {
            Ok(entry) => set.entries.push(entry),
            Err(reason) => set.skip(number, &reason),
        }
    }
    set.entries.shrink_to_fit();
    set
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADDRESS: &str = "1PzVut5X6Nx7Mv4JHHKPtVM9Jr9LJ4Rbry";

    fn parse(text: &str) -> LabelSet {
        parse_label_file("t", Some("t.csv"), text, 7)
    }

    fn one_reason(row: &str) -> String {
        let set = parse(&format!("address,name,category\n{row}\n"));
        assert_eq!((set.entries.len(), set.skipped), (0, 1), "{row}");
        set.errors[0].clone()
    }

    #[test]
    fn finds_the_header_behind_a_byte_order_mark_comments_and_crlf() {
        let set = parse(&format!(
            "\u{feff}\r\n  # title:  Mine  \r\n# other\r\n\"Category\", NAME ,address\r\n\
             personal,Me,{ADDRESS}\r\n# title: too late\r\n"
        ));
        assert_eq!(set.title.as_deref(), Some("Mine"));
        assert_eq!((set.entries.len(), set.skipped), (1, 0), "{:?}", set.errors);
        assert_eq!(set.entries[0].address, ADDRESS);
        assert_eq!(set.entries[0].script.len(), 25);
        assert_eq!(set.loaded_at, 7);
    }

    #[test]
    fn a_missing_header_column_or_an_empty_file_is_one_error() {
        for (text, line) in [("", 1), ("# only\n", 1), ("\naddress,name\nx,y\n", 2)] {
            let set = parse(text);
            assert!(set.entries.is_empty());
            let want = format!("line {line}: missing header (address,name,category)");
            assert_eq!(set.errors, [want], "{text:?}");
        }
    }

    #[test]
    fn a_broken_header_quote_is_a_missing_header() {
        assert!(parse("\"address,name,category\n").errors[0].contains("header"));
    }

    #[test]
    fn says_why_a_row_was_skipped() {
        let short = one_reason(&format!("{ADDRESS},Me"));
        assert_eq!(short, "line 2: expected 3 columns, found 2");
        let open = one_reason(&format!("{ADDRESS},\"Me,personal"));
        assert_eq!(open, "line 2: unterminated quoted field");
        let blank = one_reason(&format!("{ADDRESS},\"  \",personal"));
        assert_eq!(blank, "line 2: empty name");
    }

    #[test]
    fn ignores_whatever_follows_the_last_needed_column() {
        let set = parse(&format!(
            "address,name,category,note\n{ADDRESS},Me,personal,\"oops\n"
        ));
        assert_eq!(set.entries.len(), 1, "{:?}", set.errors);
    }

    #[test]
    fn a_name_of_exactly_the_limit_in_characters_is_kept() {
        let name = "é".repeat(MAX_LABEL_NAME_CHARS);
        let set = parse(&format!("address,name,category\n{ADDRESS},{name},other\n"));
        assert_eq!(set.entries[0].name, name);
    }

    #[test]
    fn long_fields_are_quoted_in_part_only() {
        let long = "é".repeat(100_000);
        for row in [format!("{long},Me,other"), format!("{ADDRESS},Me,{long}")] {
            let reason = one_reason(&row);
            assert!(reason.ends_with("...\""), "{reason}");
            assert!(reason.chars().count() < 100, "{reason}");
        }
    }

    #[test]
    fn a_header_of_a_million_columns_and_a_long_line_are_handled() {
        let commas = ",".repeat(1_000_000);
        let set = parse(&format!("address,name,category{commas}\n{commas}\n"));
        assert_eq!(set.skipped, 1);
    }

    #[test]
    fn arbitrary_text_never_panics() {
        const ALPHABET: &[u8] = b"abc1,\"# \t\r\n:\xc3\xa9\xff\x00title";
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        for _ in 0..3_000 {
            let bytes: Vec<u8> = (0..120)
                .map(|_| {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    ALPHABET[(state % ALPHABET.len() as u64) as usize]
                })
                .collect();
            let text = String::from_utf8_lossy(&bytes);
            let set = parse(&format!("address,name,category\n{text}"));
            assert!(set.errors.len() <= MAX_LABEL_ERRORS);
            parse(&text);
        }
    }

    #[test]
    fn builtin_sets_count_the_addresses_they_skip() {
        let entries = [ADDRESS, "nonsense", &"1".repeat(200)]
            .map(|a| (a.to_owned(), "Pool".to_owned(), LabelCategory::MiningPool));
        let set = LabelSet::builtin("pools", "Pools", entries, 3);
        assert_eq!((set.entries.len(), set.skipped), (1, 2));
        assert_eq!((set.file, set.title.as_deref()), (None, Some("Pools")));
    }
}
