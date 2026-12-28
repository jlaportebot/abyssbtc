//! Fractional sat totals per label and per `other` part, rounded once at the end.

use super::ExposureLabels;
use abyss_core::api::{
    CategoryExposure, ExposureEntity, ExposureOther, ExposureSide, Label, LabelCategory,
    MAX_EXPOSURE_ENTITIES,
};
use abyss_core::Txid;
use rustc_hash::FxHashMap;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Index of a distinct label within one analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct LabelId(usize);

/// Labels seen so far; each address is looked up once.
pub(super) struct LabelBook<L> {
    oracle: Arc<L>,
    by_address: FxHashMap<String, Option<LabelId>>,
    ids: FxHashMap<Label, LabelId>,
    labels: Vec<Label>,
}

impl<L: ExposureLabels> LabelBook<L> {
    pub fn new(oracle: Arc<L>) -> Self {
        Self {
            oracle,
            by_address: FxHashMap::default(),
            ids: FxHashMap::default(),
            labels: Vec::new(),
        }
    }

    pub fn lookup(&mut self, address: &str) -> Option<LabelId> {
        if let Some(&known) = self.by_address.get(address) {
            return known;
        }
        let id = self.oracle.label(address).map(|label| self.intern(label));
        self.by_address.insert(address.to_owned(), id);
        id
    }

    fn intern(&mut self, label: Label) -> LabelId {
        if let Some(&id) = self.ids.get(&label) {
            return id;
        }
        let id = LabelId(self.labels.len());
        self.labels.push(label.clone());
        self.ids.insert(label, id);
        id
    }

    /// Every distinct label, indexed by [`LabelId`].
    pub fn labels(&self) -> &[Label] {
        &self.labels
    }
}

/// A part of [`ExposureOther`].
#[derive(Debug, Clone, Copy)]
pub(super) enum Bucket {
    Own,
    Coinbase,
    Coinjoin,
    ExchangeLike,
    Unspent,
    Fees,
    Frontier,
    Errors,
    Burned,
}

const BUCKETS: usize = Bucket::Burned as usize + 1;

/// What one label has received.
#[derive(Default)]
struct Exposed {
    direct: f64,
    indirect: f64,
    path: Vec<Txid>,
    by_address: BTreeMap<String, f64>,
}

impl Exposed {
    /// The address that took the most; ties go to the smaller string.
    fn top_address(&self) -> String {
        let mut top: Option<(&str, f64)> = None;
        for (address, &sats) in &self.by_address {
            if top.is_none_or(|(_, best)| sats > best) {
                top = Some((address, sats));
            }
        }
        top.map_or_else(String::new, |(address, _)| address.to_owned())
    }
}

/// The totals of one direction.
#[derive(Default)]
pub(super) struct Tally {
    other: [f64; BUCKETS],
    labels: BTreeMap<LabelId, Exposed>,
}

impl Tally {
    pub fn add(&mut self, bucket: Bucket, sats: f64) {
        self.other[bucket as usize] += sats;
    }

    pub fn has(&self, label: LabelId) -> bool {
        self.labels.contains_key(&label)
    }

    /// Start the entry of `label`, first reached along `path`. The walk goes hop by hop, so the
    /// first path is a shortest one.
    pub fn open(&mut self, label: LabelId, path: Vec<Txid>) {
        self.labels.entry(label).or_default().path = path;
    }

    pub fn credit(&mut self, label: LabelId, address: &str, sats: f64, hop: u32) {
        let entry = self.labels.entry(label).or_default();
        if hop == 1 {
            entry.direct += sats;
        } else {
            entry.indirect += sats;
        }
        match entry.by_address.get_mut(address) {
            Some(total) => *total += sats,
            None => {
                entry.by_address.insert(address.to_owned(), sats);
            }
        }
    }

    /// Round into the wire form; `total`, `txs` and `all_txs` are left for the caller.
    pub fn finish(self, labels: &[Label]) -> ExposureSide {
        ExposureSide {
            categories: categories(&self.labels, labels),
            entities: entities(self.labels, labels),
            other: other(&self.other),
            ..ExposureSide::default()
        }
    }
}

fn sats(amount: f64) -> u64 {
    amount.round() as u64
}

/// Listed entities: severity, then amount (largest first), then name; truncated.
fn entities(exposed: BTreeMap<LabelId, Exposed>, labels: &[Label]) -> Vec<ExposureEntity> {
    let mut list: Vec<ExposureEntity> = exposed
        .into_iter()
        .map(|(id, entry)| ExposureEntity {
            label: labels[id.0].clone(),
            address: entry.top_address(),
            direct: sats(entry.direct),
            indirect: sats(entry.indirect),
            hops: u8::try_from(entry.path.len()).unwrap_or(u8::MAX),
            path: entry.path,
        })
        .collect();
    list.sort_by(|a, b| sort_key(a).cmp(&sort_key(b)));
    list.truncate(MAX_EXPOSURE_ENTITIES);
    list
}

fn sort_key(entity: &ExposureEntity) -> (LabelCategory, Reverse<u64>, &str, &str) {
    let amount = Reverse(entity.direct + entity.indirect);
    let label = &entity.label;
    (label.category, amount, &label.name, &label.source)
}

/// Totals over every label, listed or not, most severe category first.
fn categories(exposed: &BTreeMap<LabelId, Exposed>, labels: &[Label]) -> Vec<CategoryExposure> {
    let mut totals: BTreeMap<LabelCategory, (f64, f64)> = BTreeMap::new();
    for (id, entry) in exposed {
        let total = totals.entry(labels[id.0].category).or_default();
        total.0 += entry.direct;
        total.1 += entry.indirect;
    }
    totals
        .into_iter()
        .map(|(category, (direct, indirect))| CategoryExposure {
            category,
            direct: sats(direct),
            indirect: sats(indirect),
        })
        .filter(|c| c.direct > 0 || c.indirect > 0)
        .collect()
}

fn other(buckets: &[f64; BUCKETS]) -> ExposureOther {
    let of = |bucket: Bucket| sats(buckets[bucket as usize]);
    ExposureOther {
        own: of(Bucket::Own),
        coinbase: of(Bucket::Coinbase),
        coinjoin: of(Bucket::Coinjoin),
        exchange_like: of(Bucket::ExchangeLike),
        unspent: of(Bucket::Unspent),
        fees: of(Bucket::Fees),
        frontier: of(Bucket::Frontier),
        errors: of(Bucket::Errors),
        burned: of(Bucket::Burned),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(name: &str, category: LabelCategory) -> Label {
        Label {
            name: name.to_owned(),
            category,
            source: "test".to_owned(),
        }
    }

    fn finished(credits: &[(usize, &str, f64, u32)], labels: &[Label]) -> ExposureSide {
        let mut tally = Tally::default();
        for &(id, address, amount, hop) in credits {
            tally.credit(LabelId(id), address, amount, hop);
        }
        tally.finish(labels)
    }

    #[test]
    fn splits_direct_from_indirect_and_rounds_once_at_the_end() {
        let labels = [label("a", LabelCategory::Exchange)];
        let credits = [(0, "x", 0.4, 1), (0, "x", 0.4, 1), (0, "x", 2.5, 3)];
        let side = finished(&credits, &labels);
        assert_eq!((side.entities[0].direct, side.entities[0].indirect), (1, 3));
    }

    #[test]
    fn picks_the_largest_address_and_the_smaller_string_on_a_tie() {
        let labels = [label("a", LabelCategory::Exchange)];
        let tie = finished(&[(0, "bb", 5.0, 1), (0, "aa", 5.0, 1)], &labels);
        assert_eq!(tie.entities[0].address, "aa");
        let larger = finished(&[(0, "aa", 5.0, 1), (0, "bb", 6.0, 1)], &labels);
        assert_eq!(larger.entities[0].address, "bb");
    }

    #[test]
    fn sorts_by_severity_then_amount_then_name() {
        let labels = [
            label("big-exchange", LabelCategory::Exchange),
            label("zed", LabelCategory::Scam),
            label("amy", LabelCategory::Scam),
            label("whale", LabelCategory::Scam),
        ];
        let credits = [
            (0, "a", 900.0, 1),
            (1, "b", 5.0, 1),
            (2, "c", 5.0, 2),
            (3, "d", 7.0, 2),
        ];
        let side = finished(&credits, &labels);
        let names: Vec<&str> = side
            .entities
            .iter()
            .map(|e| e.label.name.as_str())
            .collect();
        assert_eq!(names, ["whale", "amy", "zed", "big-exchange"]);
    }

    #[test]
    fn truncates_the_list_but_not_the_category_totals() {
        let labels: Vec<Label> = (0..MAX_EXPOSURE_ENTITIES + 5)
            .map(|i| label(&format!("s{i:03}"), LabelCategory::Service))
            .collect();
        let credits: Vec<(usize, &str, f64, u32)> =
            (0..labels.len()).map(|i| (i, "a", 2.0, 1)).collect();
        let side = finished(&credits, &labels);
        assert_eq!(side.entities.len(), MAX_EXPOSURE_ENTITIES);
        assert_eq!(side.categories[0].direct, 2 * labels.len() as u64);
    }

    #[test]
    fn leaves_out_categories_that_round_to_zero() {
        let labels = [label("dust", LabelCategory::Mixer)];
        let side = finished(&[(0, "a", 0.2, 1)], &labels);
        assert!(side.categories.is_empty());
    }

    #[test]
    fn looks_an_address_up_once_and_shares_the_id_of_equal_labels() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        let mut book = LabelBook::new(Arc::new(move |address: &str| {
            seen.fetch_add(1, Ordering::SeqCst);
            (address != "none").then(|| label("one", LabelCategory::Other))
        }));
        assert_eq!(book.lookup("a"), book.lookup("b"));
        assert_eq!(book.lookup("a"), Some(LabelId(0)));
        assert_eq!(book.lookup("none"), None);
        assert_eq!(book.lookup("none"), None);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }
}
