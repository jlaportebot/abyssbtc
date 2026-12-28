//! All label sets merged into one immutable index.

use crate::set::{LabelEntry, LabelSet};
use crate::{is_bech32, push_reason, MAX_ADDRESS_LEN};
use abyss_core::api::{Label, LabelCategory, LabelPage, LabelSource, LabeledAddress};
use rustc_hash::FxHashMap;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Most output scripts an index labels; entries for further ones are dropped.
pub const MAX_LABELLED_SCRIPTS: usize = 2_000_000;
/// Shortest `q` that also matches the start of an address.
const MIN_PREFIX_LEN: usize = 4;

/// Most scripts and distinct labels an index holds.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Caps {
    pub scripts: usize,
    pub labels: usize,
}

impl Default for Caps {
    fn default() -> Self {
        Self {
            scripts: MAX_LABELLED_SCRIPTS,
            labels: MAX_LABELLED_SCRIPTS,
        }
    }
}

/// Query of `GET /api/labels` (the server validates and fills it).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LabelQuery {
    /// Part of a label name (any ASCII case), or the start of an address.
    pub q: Option<String>,
    /// Only labels of this category.
    pub category: Option<LabelCategory>,
    /// Only labels of this set.
    pub source: Option<String>,
    /// Zero-based page.
    pub page: u32,
    /// Page size.
    pub per_page: u32,
}

/// One labelled script.
#[derive(Debug)]
struct Row {
    /// The first spelling seen in set order.
    address: Arc<str>,
    /// Indices into the label table, ascending, which is `sort_labels` order.
    labels: Box<[u32]>,
}

/// All loaded sets merged; immutable, rebuilt on reload.
#[derive(Debug, Default)]
pub struct LabelIndex {
    /// Every distinct label, in `sort_labels` order.
    labels: Vec<Label>,
    /// One per labelled script, in search order: first label, then address.
    rows: Vec<Row>,
    by_script: FxHashMap<Box<[u8]>, u32>,
    /// Keyed by the canonical spelling, so that a lookup neither decodes nor allocates.
    by_address: FxHashMap<Arc<str>, u32>,
    sources: Vec<LabelSource>,
}

impl LabelIndex {
    /// Merge `sets`; [`LabelIndex::sources`] keeps their order.
    #[must_use]
    pub fn build(sets: Vec<LabelSet>) -> Self {
        let parts: Vec<Part<'_>> = sets.iter().map(|set| Part { set, failure: None }).collect();
        Self::merge(&parts, Caps::default())
    }

    /// Like [`LabelIndex::build`] over borrowed sets, holding at most `caps`.
    pub(crate) fn merge(parts: &[Part<'_>], caps: Caps) -> Self {
        let mut builder = Builder::new(caps);
        let dropped: Vec<u32> = parts.iter().map(|p| builder.add(p.set)).collect();
        let sources = parts
            .iter()
            .zip(dropped)
            .map(|(part, dropped)| part.source(dropped))
            .collect();
        builder.finish(sources)
    }

    /// The labels of an address in `sort_labels` order; empty for an unlabelled or invalid one.
    #[must_use]
    pub fn labels_for_address(&self, address: &str) -> Vec<Label> {
        let mut buffer = [0; MAX_ADDRESS_LEN];
        let row = canonical(address, &mut buffer).and_then(|a| self.by_address.get(a));
        self.labels_of_row(row)
    }

    /// The labels of an output script in `sort_labels` order.
    #[must_use]
    pub fn labels_for_script(&self, script: &[u8]) -> Vec<Label> {
        self.labels_of_row(self.by_script.get(script))
    }

    /// The labelled ones of `addresses`, keyed by the string asked.
    #[must_use]
    pub fn lookup(&self, addresses: &[String]) -> BTreeMap<String, Vec<Label>> {
        addresses
            .iter()
            .filter_map(|address| {
                let labels = self.labels_for_address(address);
                (!labels.is_empty()).then(|| (address.clone(), labels))
            })
            .collect()
    }

    /// One page of the labelled addresses matching `query`, ordered by first label, then address.
    #[must_use]
    pub fn search(&self, query: &LabelQuery) -> LabelPage {
        let matcher = Matcher::new(&self.labels, query);
        let skip = u64::from(query.page) * u64::from(query.per_page);
        let mut total = 0_u64;
        let mut items = Vec::new();
        for row in self.rows.iter().filter(|row| matcher.matches(row)) {
            if total >= skip && items.len() < query.per_page as usize {
                items.push(self.labelled(row));
            }
            total += 1;
        }
        LabelPage {
            total: saturate(total),
            page: query.page,
            per_page: query.per_page,
            items,
        }
    }

    /// The next `limit` matches of `query` (its paging is ignored) from position `from` on, in
    /// the order of [`LabelIndex::search`], and the position to go on from. Reading every match
    /// this way walks the index once.
    #[must_use]
    pub fn matches_from(
        &self,
        query: &LabelQuery,
        from: usize,
        limit: usize,
    ) -> (Vec<LabeledAddress>, Option<usize>) {
        let matcher = Matcher::new(&self.labels, query);
        let mut rest = self.rows.iter().enumerate().skip(from);
        let mut items = Vec::with_capacity(limit.min(self.rows.len()));
        for (at, row) in rest.by_ref() {
            if matcher.matches(row) {
                items.push(self.labelled(row));
            }
            if items.len() >= limit {
                return (items, Some(at + 1));
            }
        }
        (items, None)
    }

    /// One entry per set, in build order.
    #[must_use]
    pub fn sources(&self) -> Vec<LabelSource> {
        self.sources.clone()
    }

    /// Labelled scripts.
    #[must_use]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether nothing is labelled.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    fn labels_of_row(&self, row: Option<&u32>) -> Vec<Label> {
        row.map_or_else(Vec::new, |&row| self.resolve(&self.rows[row as usize]))
    }

    fn resolve(&self, row: &Row) -> Vec<Label> {
        row.labels
            .iter()
            .map(|&id| self.labels[id as usize].clone())
            .collect()
    }

    fn labelled(&self, row: &Row) -> LabeledAddress {
        LabeledAddress {
            address: row.address.to_string(),
            labels: self.resolve(row),
        }
    }
}

/// One set going into an index, with the reason its newest version could not be loaded.
pub(crate) struct Part<'a> {
    pub set: &'a LabelSet,
    pub failure: Option<&'a str>,
}

impl Part<'_> {
    /// The set's source entry before its labels are counted.
    fn source(&self, dropped: u32) -> LabelSource {
        let mut errors = self.set.errors.clone();
        if let Some(failure) = self.failure {
            push_reason(&mut errors, failure.to_owned());
        }
        if dropped > 0 {
            let reason = format!("label limit reached: {dropped} entries dropped");
            push_reason(&mut errors, reason);
        }
        LabelSource {
            name: self.set.name.clone(),
            title: self.set.title.clone(),
            file: self.set.file.clone(),
            addresses: 0,
            categories: BTreeMap::new(),
            loaded_at: self.set.loaded_at,
            skipped: self.set.skipped,
            errors,
        }
    }
}

/// (source, name, category) of a label, borrowed from the sets.
type LabelKey<'a> = (&'a str, &'a str, LabelCategory);

/// The index while its sets are being added; labels and rows are in order of appearance.
struct Builder<'a> {
    caps: Caps,
    ids: FxHashMap<LabelKey<'a>, u32>,
    labels: Vec<Label>,
    /// The set (by position) that introduced each label.
    label_sets: Vec<u32>,
    rows: Vec<(Arc<str>, Vec<u32>)>,
    by_script: FxHashMap<Box<[u8]>, u32>,
    sets: u32,
}

impl<'a> Builder<'a> {
    fn new(caps: Caps) -> Self {
        Self {
            caps,
            ids: FxHashMap::default(),
            labels: Vec::new(),
            label_sets: Vec::new(),
            rows: Vec::new(),
            by_script: FxHashMap::default(),
            sets: 0,
        }
    }

    /// Add one set; returns how many of its entries the limits dropped.
    fn add(&mut self, set: &'a LabelSet) -> u32 {
        let mut dropped = 0_u32;
        for entry in &set.entries {
            if self.add_entry(&set.name, entry).is_none() {
                dropped = dropped.saturating_add(1);
            }
        }
        self.sets += 1;
        dropped
    }

    /// Label the entry's script; `None` when a new script or label would exceed its limit.
    fn add_entry(&mut self, source: &'a str, entry: &'a LabelEntry) -> Option<()> {
        let row = match self.by_script.get(entry.script.as_slice()) {
            Some(&row) => row,
            None => next_index(self.rows.len(), self.caps.scripts)?,
        };
        let id = self.label_of(source, entry)?;
        if row as usize == self.rows.len() {
            self.by_script.insert(entry.script.as_slice().into(), row);
            self.rows
                .push((entry.address.as_str().into(), Vec::with_capacity(1)));
        }
        let labels = &mut self.rows[row as usize].1;
        // Only repeats in a row are caught here; `sort_label_table` removes the rest.
        if labels.last() != Some(&id) {
            labels.push(id);
        }
        Some(())
    }

    fn label_of(&mut self, source: &'a str, entry: &'a LabelEntry) -> Option<u32> {
        let key = (source, entry.name.as_str(), entry.category);
        if let Some(&id) = self.ids.get(&key) {
            return Some(id);
        }
        let id = next_index(self.labels.len(), self.caps.labels)?;
        self.ids.insert(key, id);
        self.labels.push(Label {
            name: entry.name.clone(),
            category: entry.category,
            source: source.to_owned(),
        });
        self.label_sets.push(self.sets);
        Some(id)
    }

    /// Put labels and rows in their final order, count each source and map addresses to rows.
    fn finish(mut self, mut sources: Vec<LabelSource>) -> LabelIndex {
        drop(std::mem::take(&mut self.ids));
        let (labels, label_sets) = self.sort_label_table();
        let rows = self.sort_rows();
        count(&mut sources, &rows, &labels, &label_sets);
        let by_address = map_addresses(&rows);
        LabelIndex {
            labels,
            rows,
            by_script: self.by_script,
            by_address,
            sources,
        }
    }

    /// The label table in `sort_labels` order, with every row's ids rewritten to match.
    fn sort_label_table(&mut self) -> (Vec<Label>, Vec<u32>) {
        let mut table: Vec<(u32, Label)> = (0..).zip(std::mem::take(&mut self.labels)).collect();
        table.sort_by(|(_, a), (_, b)| {
            (a.category, &a.source, &a.name).cmp(&(b.category, &b.source, &b.name))
        });
        let new_ids = inverse(table.iter().map(|&(old, _)| old));
        for (_, labels) in &mut self.rows {
            labels.iter_mut().for_each(|id| *id = new_ids[*id as usize]);
            labels.sort_unstable();
            labels.dedup();
        }
        let sets = table
            .iter()
            .map(|&(old, _)| self.label_sets[old as usize])
            .collect();
        (table.into_iter().map(|(_, label)| label).collect(), sets)
    }

    /// The rows in search order, with the script map rewritten to match.
    fn sort_rows(&mut self) -> Vec<Row> {
        let mut rows: Vec<(u32, Row)> = (0..)
            .zip(std::mem::take(&mut self.rows))
            .map(|(old, (address, labels))| {
                let labels = labels.into_boxed_slice();
                (old, Row { address, labels })
            })
            .collect();
        rows.sort_unstable_by(|(_, a), (_, b)| {
            (a.labels[0], &a.address).cmp(&(b.labels[0], &b.address))
        });
        let new_rows = inverse(rows.iter().map(|&(old, _)| old));
        self.by_script
            .values_mut()
            .for_each(|row| *row = new_rows[*row as usize]);
        rows.into_iter().map(|(_, row)| row).collect()
    }
}

/// The index of the next element of a table of `len`, or `None` when the table is at `limit` or
/// its index would not fit.
fn next_index(len: usize, limit: usize) -> Option<u32> {
    u32::try_from(len).ok().filter(|_| len < limit)
}

fn saturate(count: u64) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// For a permutation given as the old position at each new one: the new position of each old one.
fn inverse(old_positions: impl ExactSizeIterator<Item = u32>) -> Vec<u32> {
    let mut new_positions = vec![0; old_positions.len()];
    for (new, old) in (0..).zip(old_positions) {
        new_positions[old as usize] = new;
    }
    new_positions
}

/// Fill every source's `addresses` and `categories` from the rows.
fn count(sources: &mut [LabelSource], rows: &[Row], labels: &[Label], label_sets: &[u32]) {
    // The row each source counted last, so that a row counts once per source.
    let mut counted = vec![usize::MAX; sources.len()];
    for (number, row) in rows.iter().enumerate() {
        for &id in &row.labels {
            let set = label_sets[id as usize] as usize;
            let source = &mut sources[set];
            *source
                .categories
                .entry(labels[id as usize].category)
                .or_default() += 1;
            if std::mem::replace(&mut counted[set], number) != number {
                source.addresses += 1;
            }
        }
    }
}

/// Canonical spelling of every row's address, sharing the row's string when it already is one.
fn map_addresses(rows: &[Row]) -> FxHashMap<Arc<str>, u32> {
    let mut map = FxHashMap::with_capacity_and_hasher(rows.len(), Default::default());
    for (number, row) in (0..).zip(rows) {
        let address = &row.address;
        let folds = is_bech32(address) && address.bytes().any(|b| b.is_ascii_uppercase());
        let key = if folds {
            address.to_ascii_lowercase().into()
        } else {
            Arc::clone(address)
        };
        map.insert(key, number);
    }
    map
}

/// The spelling the address map is keyed by: bech32 in lower case (using `buffer`), anything else
/// as it is. `None` for strings that cannot be an address.
fn canonical<'a>(address: &'a str, buffer: &'a mut [u8; MAX_ADDRESS_LEN]) -> Option<&'a str> {
    if address.len() > MAX_ADDRESS_LEN {
        return None;
    }
    if !is_bech32(address) || !address.bytes().any(|b| b.is_ascii_uppercase()) {
        return Some(address);
    }
    if address.bytes().any(|b| b.is_ascii_lowercase()) {
        return None;
    }
    let lower = &mut buffer[..address.len()];
    lower.copy_from_slice(address.as_bytes());
    lower.make_ascii_lowercase();
    std::str::from_utf8(lower).ok()
}

/// A query prepared against one label table.
struct Matcher<'q> {
    q: Option<&'q str>,
    /// Per label: `None` when a filter excludes it, else whether it matches by itself.
    labels: Vec<Option<bool>>,
}

impl<'q> Matcher<'q> {
    fn new(labels: &[Label], query: &'q LabelQuery) -> Self {
        let q = query.q.as_deref();
        let judge = |label: &Label| {
            let category = query.category.is_none_or(|c| c == label.category);
            let source = query.source.as_ref().is_none_or(|s| *s == label.source);
            (category && source).then(|| q.is_none_or(|q| contains_ignoring_case(&label.name, q)))
        };
        Self {
            q,
            labels: labels.iter().map(judge).collect(),
        }
    }

    /// Whether a label of the row passes the filters and it, or the address, matches `q`.
    fn matches(&self, row: &Row) -> bool {
        let mut passed = false;
        for &id in &row.labels {
            match self.labels[id as usize] {
                Some(true) => return true,
                Some(false) => passed = true,
                None => {}
            }
        }
        passed && self.q.is_some_and(|q| starts_address(&row.address, q))
    }
}

fn contains_ignoring_case(text: &str, part: &str) -> bool {
    part.is_empty()
        || text
            .as_bytes()
            .windows(part.len())
            .any(|window| window.eq_ignore_ascii_case(part.as_bytes()))
}

/// Whether `q` is long enough and starts `address`: any case for bech32, exact for base58.
fn starts_address(address: &str, q: &str) -> bool {
    if q.len() < MIN_PREFIX_LEN {
        return false;
    }
    let Some(start) = address.as_bytes().get(..q.len()) else {
        return false;
    };
    if is_bech32(address) {
        start.eq_ignore_ascii_case(q.as_bytes())
    } else {
        start == q.as_bytes()
    }
}

#[cfg(test)]
mod tests;
