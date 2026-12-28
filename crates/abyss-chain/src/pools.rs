//! Pool table: naming the pool that mined a block from its coinbase transaction.
//!
//! The table is the community table of [mempool/mining-pools]
//! (https://github.com/mempool/mining-pools, MIT licence), compiled into the
//! binary from `data/pools-v2.json`. A block's coinbase identifies its pool
//! in two steps: first the coinbase outputs' payout addresses, in output
//! order, then the scriptSig tags.
//!
//! Identification inputs (the coinbase scriptSig and the payout scripts) are
//! kept on each stored [`BlockRecord`](abyss_store::BlockRecord), so a newer
//! table re-identifies every stored block on the next start without
//! refetching anything.
//!
//! Upstream treats tags as regular expressions. The only regex syntax the
//! table actually uses is `.` and a trailing `$`; both are matched literally
//! here: a tag is an ASCII-case-insensitive substring of the scriptSig.

use std::collections::hash_map::Entry;
use std::sync::LazyLock;

use abyss_core::api::{pool_slug, UNKNOWN_POOL_SLUG};
use abyss_core::script::script_of;
use abyss_core::TxView;
use abyss_store::records::MAX_COINBASE_SCRIPT_SIG;
use abyss_store::{BlockRecord, CoinbaseInfo};
use bitcoin::{address::NetworkUnchecked, Address};
use rustc_hash::FxHashMap;
use serde::Deserialize;
use tracing::{error, warn};

/// One mining pool of a pool table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolEntry {
    /// Pool name, e.g. "Foundry USA".
    pub name: String,
    /// URL slug of [`name`](PoolEntry::name), e.g. "foundry-usa".
    pub slug: String,
    /// Pool homepage, when the table gives one.
    pub link: Option<String>,
    /// Coinbase scriptSig tags that identify the pool, matched as
    /// ASCII-case-insensitive substrings of the scriptSig.
    pub tags: Vec<String>,
    /// Coinbase payout addresses that identify the pool.
    pub addresses: Vec<String>,
}

/// A parsed pool table with its lookup indexes.
#[derive(Debug)]
pub struct PoolTable {
    /// Pools in table order.
    entries: Vec<PoolEntry>,
    /// Payout script (as it appears on-chain) -> index of the first pool
    /// that pays it, in table order.
    payouts: FxHashMap<Box<[u8]>, u16>,
    /// Lowercased tag -> pool index, in table order; the first pool with a
    /// given tag wins.
    tags: Vec<(Box<[u8]>, u16)>,
    /// Slug -> pool index.
    slugs: FxHashMap<String, u16>,
}

/// An empty table: no pool can be identified.
impl Default for PoolTable {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            payouts: FxHashMap::default(),
            tags: Vec::new(),
            slugs: FxHashMap::default(),
        }
    }
}

/// Why a pool table was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PoolTableError {
    /// The file is not valid JSON.
    #[error("invalid pool table JSON: {0}")]
    InvalidJson(String),
    /// A pool name slugs to nothing at all.
    #[error("pool table entry {name} has an empty slug")]
    EmptySlug { name: String },
    /// `unknown` is reserved for unidentified pools.
    #[error("slug {slug} of pool {name} is reserved for unidentified pools")]
    ReservedSlug { name: String, slug: String },
    /// Two entries slug alike.
    #[error("duplicate pool slug {slug} (first used by pool {first}, then by pool {second})")]
    DuplicateSlug {
        slug: String,
        first: String,
        second: String,
    },
    /// A payout address is not a valid mainnet bitcoin address.
    #[error("pool {name} has an invalid payout address {address}: {reason}")]
    InvalidAddress {
        name: String,
        address: String,
        reason: String,
    },
}

#[derive(Deserialize)]
struct PoolRaw {
    name: String,
    #[serde(default)]
    addresses: Vec<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    link: Option<String>,
}

impl PoolTable {
    /// The built-in table: `data/pools-v2.json`, parsed once.
    ///
    /// If the vendored file ever fails to parse, log the error and fall back
    /// to an empty table: production code here never panics.
    pub fn builtin() -> &'static PoolTable {
        static BUILTIN: LazyLock<PoolTable> = LazyLock::new(|| {
            let json = include_str!("../data/pools-v2.json");
            let raw: Vec<PoolRaw> = match serde_json::from_str(json) {
                Ok(raw) => raw,
                Err(error) => {
                    error!(
                        error = %error,
                        "built-in pool table JSON is unusable; falling back to an empty table"
                    );
                    return PoolTable::default();
                }
            };
            let mut table = PoolTable {
                entries: Vec::with_capacity(raw.len()),
                payouts: FxHashMap::default(),
                tags: Vec::new(),
                slugs: FxHashMap::default(),
            };
            for pool in raw {
                if let Err(e) = table.add_pool_lenient(pool) {
                    tracing::warn!(error = %e, "skipping pool entry in built-in pool table");
                }
            }
            table
        });
        &BUILTIN
    }

    /// Parse a JSON array of objects `{id, name, addresses, tags, link}`.
    /// Extra keys are ignored; missing `addresses`/`tags` are empty; a missing
    /// or empty `link` is `None`.
    pub fn parse(json: &str) -> Result<PoolTable, PoolTableError> {
        let raw: Vec<PoolRaw> = serde_json::from_str(json)
            .map_err(|error| PoolTableError::InvalidJson(error.to_string()))?;
        let mut table = PoolTable {
            entries: Vec::with_capacity(raw.len()),
            payouts: FxHashMap::default(),
            tags: Vec::new(),
            slugs: FxHashMap::default(),
        };
        for pool in raw {
            table.add_pool(pool)?;
        }
        Ok(table)
    }

    fn add_pool(&mut self, pool: PoolRaw) -> Result<(), PoolTableError> {
        let name = pool.name;
        let slug = pool_slug(&name);
        if slug.is_empty() {
            return Err(PoolTableError::EmptySlug { name });
        }
        if slug == UNKNOWN_POOL_SLUG {
            return Err(PoolTableError::ReservedSlug { name, slug });
        }
        if let Entry::Occupied(occupied) = self.slugs.entry(slug.clone()) {
            return Err(PoolTableError::DuplicateSlug {
                slug,
                first: self.entries[usize::from(*occupied.get())].name.clone(),
                second: name.clone(),
            });
        }
        let index = self.entries.len() as u16;
        self.tags.extend(Self::collect_tags(&pool.tags, index));
        for result in Self::collect_addresses(&name, &pool.addresses) {
            let script = result?;
            self.payouts.entry(script).or_insert(index);
        }
        self.slugs.insert(slug.clone(), index);
        self.entries.push(PoolEntry {
            name,
            slug,
            link: pool.link.filter(|link| !link.is_empty()),
            tags: pool.tags,
            addresses: pool.addresses,
        });
        Ok(())
    }

    /// Like [`add_pool`] but converts payout addresses without network
    /// restriction, so the vendored table stays usable even if it lists a
    /// testnet address: used by [`builtin`].
    fn add_pool_lenient(&mut self, pool: PoolRaw) -> Result<(), PoolTableError> {
        let name = pool.name;
        let slug = pool_slug(&name);
        if slug.is_empty() {
            return Err(PoolTableError::EmptySlug { name });
        }
        if slug == UNKNOWN_POOL_SLUG {
            return Err(PoolTableError::ReservedSlug { name, slug });
        }
        if let Entry::Occupied(occupied) = self.slugs.entry(slug.clone()) {
            return Err(PoolTableError::DuplicateSlug {
                slug,
                first: self.entries[usize::from(*occupied.get())].name.clone(),
                second: name.clone(),
            });
        }
        let index = self.entries.len() as u16;
        self.tags.extend(Self::collect_tags(&pool.tags, index));
        for address in &pool.addresses {
            if let Some(script) = Self::script_for_address_lenient(address) {
                self.payouts.entry(script).or_insert(index);
            } else {
                warn!(%name, address, "skipping unparseable payout address in built-in pool table");
            }
        }
        self.slugs.insert(slug.clone(), index);
        self.entries.push(PoolEntry {
            name,
            slug,
            link: pool.link.filter(|link| !link.is_empty()),
            tags: pool.tags,
            addresses: pool.addresses,
        });
        Ok(())
    }

    /// Convert a payout address string to its scriptPubKey bytes, accepting
    /// any Bitcoin network (mainnet, testnet, regtest). Returns `None` when
    /// the address string is not parseable or uses an unsupported network.
    fn script_for_address_lenient(address: &str) -> Option<Box<[u8]>> {
        let unchecked: Address<NetworkUnchecked> = address.parse().ok()?;
        let checked = unchecked
            .clone()
            .require_network(bitcoin::Network::Bitcoin)
            .or_else(|_| unchecked.require_network(bitcoin::Network::Testnet))
            .ok()?;
        Some(checked.script_pubkey().into_bytes().into_boxed_slice())
    }

    /// Lowercased tags of one pool, paired with its entry index.
    fn collect_tags(pool_tags: &[String], index: u16) -> Vec<(Box<[u8]>, u16)> {
        let mut out = Vec::new();
        for tag in pool_tags {
            let lowered = tag.to_ascii_lowercase();
            if !lowered.is_empty() {
                out.push((lowered.into_bytes().into_boxed_slice(), index));
            }
        }
        out
    }

    /// Payout scripts of one pool, validated against the script parser.
    /// Returns one result per address; invalid addresses yield an error entry.
    fn collect_addresses(
        name: &str,
        addresses: &[String],
    ) -> Vec<Result<Box<[u8]>, PoolTableError>> {
        let mut out = Vec::new();
        for address in addresses {
            out.push(match script_of(address) {
                Ok(script) => Ok(script.into_bytes().into_boxed_slice()),
                Err(reason) => Err(PoolTableError::InvalidAddress {
                    name: name.to_string(),
                    address: address.clone(),
                    reason: reason.to_string(),
                }),
            });
        }
        out
    }

    /// The pool identified by `coinbase`, or `None` when no rule matches.
    ///
    /// Payout scripts are consulted first, in output order: the first script
    /// the table pays to wins. Otherwise the scriptSig is ASCII-lowercased
    /// once into a stack buffer and the precomputed lowercased tags are tried
    /// in table order; the first tag that is a substring wins. No heap
    /// allocation happens per call.
    pub fn identify(&self, coinbase: &CoinbaseInfo) -> Option<&PoolEntry> {
        for payout in &coinbase.payouts {
            if let Some(&index) = self.payouts.get(payout.as_slice()) {
                return Some(&self.entries[index as usize]);
            }
        }
        let mut sig = [0u8; MAX_COINBASE_SCRIPT_SIG];
        let len = coinbase.script_sig.len().min(MAX_COINBASE_SCRIPT_SIG);
        sig[..len].copy_from_slice(&coinbase.script_sig[..len]);
        for byte in &mut sig[..len] {
            *byte = byte.to_ascii_lowercase();
        }
        let sig = &sig[..len];
        for (tag, index) in &self.tags {
            if sig.windows(tag.len()).any(|window| window == tag.as_ref()) {
                return Some(&self.entries[*index as usize]);
            }
        }
        None
    }

    /// The pool with `slug`, or `None`.
    pub fn by_slug(&self, slug: &str) -> Option<&PoolEntry> {
        self.slugs
            .get(slug)
            .map(|&index| &self.entries[index as usize])
    }

    /// The pools in table order.
    pub fn pools(&self) -> &[PoolEntry] {
        &self.entries
    }
}

/// Identification inputs of a coinbase transaction.
pub fn coinbase_info<'a>(coinbase: &TxView<'a>) -> CoinbaseInfo {
    let script_sig = coinbase
        .inputs()
        .next()
        .map_or(&[][..], |input| input.script_sig());
    let outputs: Vec<&[u8]> = coinbase
        .outputs()
        .map(|output| output.script_pubkey())
        .collect();
    CoinbaseInfo::new(script_sig, outputs)
}

/// The pool a stored block shows: re-identified with the built-in table when
/// the record kept its coinbase data, else the name stored when the block was
/// loaded (records written before this change).
pub fn pool_name(record: &BlockRecord) -> Option<String> {
    if let Some(coinbase) = &record.coinbase {
        PoolTable::builtin()
            .identify(coinbase)
            .map(|entry| entry.name.clone())
    } else {
        record.pool.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(json: &str) -> PoolTable {
        PoolTable::parse(json).expect("table parses")
    }

    #[test]
    fn parse_empty_table_is_usable() {
        let table = PoolTable::parse("[]").expect("parses");
        assert!(table.pools().is_empty());
        assert!(table.identify(&CoinbaseInfo::default()).is_none());
    }

    #[test]
    fn parse_rejects_invalid_json() {
        assert!(PoolTable::parse("{oops").is_err());
    }

    #[test]
    fn parse_rejects_empty_slug() {
        let error = PoolTable::parse(
            r#"[{"id": 1, "name": "!!!", "addresses": [], "tags": [], "link": ""}]"#,
        )
        .unwrap_err();
        assert!(error.to_string().contains("!!!"));
    }

    #[test]
    fn parse_rejects_reserved_slug() {
        let error = PoolTable::parse(
            r#"[{"id": 1, "name": "Unknown", "addresses": [], "tags": [], "link": ""}]"#,
        )
        .unwrap_err();
        assert!(error.to_string().contains("unknown"));
    }

    #[test]
    fn parse_rejects_duplicate_slug() {
        let error = PoolTable::parse(
            r#"[
                {"id": 1, "name": "A B", "addresses": [], "tags": [], "link": ""},
                {"id": 2, "name": "a-b", "addresses": [], "tags": [], "link": ""}
            ]"#,
        )
        .unwrap_err();
        assert!(error.to_string().contains("a-b"));
    }

    #[test]
    fn parse_rejects_invalid_address() {
        let error = PoolTable::parse(
            r#"[{"id": 1, "name": "X Pool", "addresses": ["notanaddress"], "tags": [], "link": ""}]"#,
        )
        .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("X Pool"));
        assert!(message.contains("notanaddress"));
    }

    #[test]
    fn identify_consults_payouts_before_tags() {
        let foundry = script_of("12KKDt4Mj7N5UAkQMN7LtPZMayenXHa8KL")
            .expect("address parses")
            .as_bytes()
            .to_vec();
        let table = table(
            r#"[
                {"id": 1, "name": "Foundry USA", "addresses": ["12KKDt4Mj7N5UAkQMN7LtPZMayenXHa8KL"], "tags": ["/Foundry USA Pool #dropgold/"], "link": "https://foundrydigital.com"},
                {"id": 2, "name": "AntPool", "addresses": [], "tags": ["AntPool"], "link": ""}
            ]"#,
        );
        let coinbase = CoinbaseInfo::new(b"xxAntPoolyy", [foundry.as_slice()]);
        assert_eq!(
            table.identify(&coinbase).map(|entry| entry.name.as_str()),
            Some("Foundry USA")
        );
        let coinbase = CoinbaseInfo::new(b"xxAntPoolyy", []);
        assert_eq!(
            table.identify(&coinbase).map(|entry| entry.name.as_str()),
            Some("AntPool")
        );
    }

    #[test]
    fn identify_tags_match_ascii_case_insensitively() {
        let table = table(
            r#"[{"id": 1, "name": "AntPool", "addresses": [], "tags": ["AntPool"], "link": ""}]"#,
        );
        let coinbase = CoinbaseInfo::new(b"xxANTPOOLyy", []);
        assert_eq!(
            table.identify(&coinbase).map(|entry| entry.name.as_str()),
            Some("AntPool")
        );
    }

    #[test]
    fn identify_empty_tag_never_matches() {
        let table =
            table(r#"[{"id": 1, "name": "Empty", "addresses": [], "tags": [""], "link": ""}]"#);
        let coinbase = CoinbaseInfo::new(b"anything", []);
        assert_eq!(table.identify(&coinbase), None);
    }

    #[test]
    fn by_slug_looks_up_pools() {
        let table = table(
            r#"[
                {"id": 1, "name": "Foundry USA", "addresses": [], "tags": [], "link": ""},
                {"id": 2, "name": "BTC.com", "addresses": [], "tags": [], "link": ""}
            ]"#,
        );
        assert_eq!(
            table
                .by_slug("foundry-usa")
                .map(|entry| entry.name.as_str()),
            Some("Foundry USA")
        );
        assert_eq!(
            table.by_slug("btc-com").map(|entry| entry.name.as_str()),
            Some("BTC.com")
        );
        assert!(table.by_slug("unknown").is_none());
        assert!(table.by_slug("nope").is_none());
    }

    #[test]
    fn identify_duplicate_address_stays_with_the_first_pool() {
        let script = script_of("12KKDt4Mj7N5UAkQMN7LtPZMayenXHa8KL").expect("address parses");
        let table = table(
            r#"[
                {"id": 1, "name": "First Pool", "addresses": ["12KKDt4Mj7N5UAkQMN7LtPZMayenXHa8KL"], "tags": [], "link": ""},
                {"id": 2, "name": "Second Pool", "addresses": ["12KKDt4Mj7N5UAkQMN7LtPZMayenXHa8KL"], "tags": [], "link": ""}
            ]"#,
        );
        let coinbase = CoinbaseInfo::new(&[], [script.as_bytes()]);
        assert_eq!(
            table.identify(&coinbase).map(|entry| entry.name.as_str()),
            Some("First Pool")
        );
    }
}
