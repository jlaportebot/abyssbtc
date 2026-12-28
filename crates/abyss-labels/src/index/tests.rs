use super::*;
use crate::parse_label_file;
use abyss_core::api::MAX_LABEL_ERRORS;

const BECH32: &str = "bc1q39dled8an7enuxtmjql3pk7ny8kzvsxhd924sl";
const P2PKH: &str = "1PzVut5X6Nx7Mv4JHHKPtVM9Jr9LJ4Rbry";
const P2SH: &str = "3C9sAKXrBVpJVe3b738yik4LPHpPmceBgd";

fn set(name: &str, rows: &[(&str, &str, &str)]) -> LabelSet {
    let lines: String = rows
        .iter()
        .map(|(a, n, c)| format!("{a},{n},{c}\n"))
        .collect();
    parse_label_file(name, None, &format!("address,name,category\n{lines}"), 1)
}

fn search(index: &LabelIndex, q: &str) -> Vec<String> {
    let query = LabelQuery {
        q: Some(q.to_owned()),
        per_page: 10,
        ..LabelQuery::default()
    };
    let page = index.search(&query);
    page.items.into_iter().map(|i| i.address).collect()
}

#[test]
fn an_empty_index_answers_nothing() {
    let index = LabelIndex::build(vec![]);
    assert!(index.is_empty() && index.sources().is_empty());
    assert!(index.labels_for_address(P2SH).is_empty());
    assert_eq!(index.search(&LabelQuery::default()).total, 0);
}

#[test]
fn finds_a_script_and_both_cases_of_a_bech32_address() {
    let upper = BECH32.to_ascii_uppercase();
    let index = LabelIndex::build(vec![set("a", &[(&upper, "Me", "personal")])]);
    let script = abyss_core::script::script_of(BECH32).expect("valid");
    assert_eq!(index.labels_for_script(script.as_bytes()).len(), 1);
    assert_eq!(index.labels_for_address(BECH32).len(), 1);
    assert_eq!(index.labels_for_address(&upper).len(), 1);
    assert_eq!(search(&index, "Me"), [upper]);
    assert_eq!(index.len(), 1);
}

#[test]
fn mixed_case_bech32_and_overlong_strings_match_nothing() {
    let index = LabelIndex::build(vec![set("a", &[(BECH32, "Me", "personal")])]);
    let mixed = BECH32.replacen('q', "Q", 1);
    for asked in [mixed.as_str(), &BECH32.repeat(3), "BC1", "bc1é", ""] {
        assert!(index.labels_for_address(asked).is_empty(), "{asked:?}");
    }
}

#[test]
fn base58_is_case_sensitive_in_lookups_and_prefixes() {
    let index = LabelIndex::build(vec![set("a", &[(P2PKH, "Me", "personal")])]);
    assert!(index
        .labels_for_address(&P2PKH.to_ascii_lowercase())
        .is_empty());
    assert_eq!(search(&index, &P2PKH[..4]), [P2PKH]);
    assert!(search(&index, &P2PKH[..4].to_ascii_lowercase()).is_empty());
    assert!(search(&index, &P2PKH.repeat(2)).is_empty());
}

#[test]
fn a_bech32_prefix_matches_in_either_case() {
    let index = LabelIndex::build(vec![set("a", &[(BECH32, "Me", "personal")])]);
    assert_eq!(search(&index, "BC1Q39"), [BECH32]);
    assert!(search(&index, "bc1").is_empty());
}

#[test]
fn an_address_prefix_needs_a_label_that_passes_the_filters() {
    let index = LabelIndex::build(vec![set("a", &[(P2PKH, "Me", "personal")])]);
    let query = LabelQuery {
        q: Some(P2PKH[..6].to_owned()),
        category: Some(LabelCategory::Mixer),
        per_page: 10,
        ..LabelQuery::default()
    };
    assert_eq!(index.search(&query).total, 0);
}

#[test]
fn repeated_rows_count_once_however_many_labels_an_address_has() {
    let names: Vec<String> = (0..40).map(|n| format!("n{n:02}")).collect();
    let rows: Vec<(&str, &str, &str)> = names
        .iter()
        .chain(&names)
        .map(|n| (P2SH, n.as_str(), "other"))
        .collect();
    let index = LabelIndex::build(vec![set("a", &rows)]);
    let got: Vec<String> = index
        .labels_for_address(P2SH)
        .into_iter()
        .map(|l| l.name)
        .collect();
    assert_eq!(got, names);
    let source = &index.sources()[0];
    assert_eq!(source.addresses, 1);
    assert_eq!(source.categories[&LabelCategory::Other], 40);
}

#[test]
fn a_page_beyond_the_end_is_empty_and_keeps_the_total() {
    let index = LabelIndex::build(vec![set("a", &[(P2SH, "Me", "personal")])]);
    for (page, per_page) in [(1, 10), (u32::MAX, u32::MAX), (0, 0)] {
        let query = LabelQuery {
            page,
            per_page,
            ..LabelQuery::default()
        };
        let got = index.search(&query);
        assert_eq!((got.total, got.items.len()), (1, 0), "{page} {per_page}");
    }
}

#[test]
fn entries_over_the_script_limit_are_dropped_and_reported() {
    let mut first = set("a", &[(P2SH, "A", "other")]);
    first.errors = vec!["earlier".to_owned(); MAX_LABEL_ERRORS];
    let second = set(
        "b",
        &[
            (P2PKH, "B", "other"),
            (P2SH, "B", "other"),
            (BECH32, "B", "other"),
        ],
    );
    let parts = [&first, &second].map(|set| Part { set, failure: None });
    let index = LabelIndex::merge(
        &parts,
        Caps {
            scripts: 1,
            ..Caps::default()
        },
    );
    assert_eq!(index.len(), 1);
    assert_eq!(
        index.labels_for_address(P2SH).len(),
        2,
        "known scripts still gain labels"
    );
    assert!(index.labels_for_address(P2PKH).is_empty());
    let sources = index.sources();
    assert_eq!(sources[0].errors.len(), MAX_LABEL_ERRORS);
    assert_eq!(
        sources[1].errors,
        ["label limit reached: 2 entries dropped"]
    );
    assert_eq!((sources[1].addresses, sources[1].skipped), (1, 0));
}

#[test]
fn a_load_failure_is_listed_with_the_parse_errors() {
    let broken = set("a", &[("bad", "A", "other")]);
    let part = Part {
        set: &broken,
        failure: Some("gone"),
    };
    let errors = LabelIndex::merge(&[part], Caps::default())
        .sources()
        .remove(0)
        .errors;
    assert_eq!(errors.len(), 2);
    assert_eq!(errors[1], "gone");
}

#[test]
fn distinct_labels_over_the_limit_are_dropped_and_reported() {
    let first = set("a", &[(P2SH, "A", "other"), (P2PKH, "B", "other")]);
    let second = set("b", &[(BECH32, "C", "other"), (P2SH, "D", "other")]);
    let parts = [&first, &second].map(|set| Part { set, failure: None });
    let caps = Caps {
        labels: 2,
        ..Caps::default()
    };
    let index = LabelIndex::merge(&parts, caps);
    assert_eq!(index.len(), 2, "a script is not listed without a label");
    assert!(index.labels_for_address(BECH32).is_empty());
    assert_eq!(index.labels_for_address(P2SH).len(), 1);
    let errors = index.sources().remove(1).errors;
    assert_eq!(errors, ["label limit reached: 2 entries dropped"]);
}

#[test]
fn an_index_into_a_full_table_is_refused_rather_than_asserted() {
    assert_eq!(next_index(0, 1), Some(0));
    assert_eq!(next_index(1, 1), None);
    assert_eq!(next_index(usize::MAX, usize::MAX), None);
}

#[test]
fn reading_in_batches_gives_every_match_once_in_search_order() {
    let rows = [
        (P2SH, "A", "other"),
        (P2PKH, "B", "scam"),
        (BECH32, "C", "other"),
    ];
    let index = LabelIndex::build(vec![set("a", &rows)]);
    for category in [None, Some(LabelCategory::Other)] {
        let query = LabelQuery {
            category,
            per_page: 10,
            ..LabelQuery::default()
        };
        let mut read = Vec::new();
        let mut from = Some(0);
        while let Some(at) = from {
            let (items, next) = index.matches_from(&query, at, 1);
            read.extend(items);
            from = next;
        }
        assert_eq!(read, index.search(&query).items);
    }
}
