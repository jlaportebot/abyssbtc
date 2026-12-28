//! Address labels: who is behind an address (`docs/API.md` "Labels").
//!
//! * [`LabelSet`]: one parsed label file or built-in set ([`parse_label_file`]).
//! * [`LabelIndex`]: all sets merged, for lookups, search and the source list.
//! * [`LabelStore`]: built-in sets plus a directory of `*.csv` files, reloaded when they change.
//!
//! Label files are untrusted input: parsing never fails or panics, takes time linear in the file
//! size, and files over [`MAX_LABEL_FILE_BYTES`] are refused.

mod csv;
mod index;
mod set;
mod store;

pub use index::{LabelIndex, LabelQuery, MAX_LABELLED_SCRIPTS};
pub use set::{parse_label_file, LabelEntry, LabelSet};
pub use store::{LabelStore, MAX_LABEL_FILE_BYTES};

use abyss_core::api::MAX_LABEL_ERRORS;

/// Longest string that can be a mainnet address (the bech32 length limit).
const MAX_ADDRESS_LEN: usize = 90;

/// Whether `address` is spelled as a mainnet bech32 address, whose case does not matter.
fn is_bech32(address: &str) -> bool {
    address
        .as_bytes()
        .get(..3)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"bc1"))
}

/// Append `reason`, giving up the last earlier one when the list is full.
fn push_reason(errors: &mut Vec<String>, reason: String) {
    errors.truncate(MAX_LABEL_ERRORS - 1);
    errors.push(reason);
}
