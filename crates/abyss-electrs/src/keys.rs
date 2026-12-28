//! Row layout of the electrs index CFs: `prefix[8] ‖ height u32 LE`.

use abyss_core::hash::HASH_PREFIX_LEN;
use abyss_core::Height;

/// Length of an index row key.
pub(crate) const ROW_LEN: usize = HASH_PREFIX_LEN + 4;

/// Parse the height out of a 12-byte row key; `None` when the row is malformed.
pub(crate) fn row_height(key: &[u8]) -> Option<Height> {
    if key.len() != ROW_LEN {
        return None;
    }
    let mut raw = [0u8; 4];
    raw.copy_from_slice(&key[HASH_PREFIX_LEN..]);
    Some(Height(u32::from_le_bytes(raw)))
}

/// Smallest 8-byte prefix strictly greater than `prefix` (big-endian), `None` for all-0xff.
pub(crate) fn prefix_successor(prefix: [u8; HASH_PREFIX_LEN]) -> Option<[u8; HASH_PREFIX_LEN]> {
    u64::from_be_bytes(prefix)
        .checked_add(1)
        .map(u64::to_be_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_height_reads_little_endian() {
        let key = [0, 0, 0, 0, 0, 0, 0, 1, 0xd3, 0xde, 0, 0];
        assert_eq!(row_height(&key), Some(Height(57043)));
    }

    #[test]
    fn row_height_rejects_wrong_length() {
        assert_eq!(row_height(&[0; 11]), None);
        assert_eq!(row_height(&[0; 13]), None);
    }

    #[test]
    fn prefix_successor_carries_and_saturates() {
        assert_eq!(
            prefix_successor([0, 0, 0, 0, 0, 0, 0, 0xff]),
            Some([0, 0, 0, 0, 0, 0, 1, 0])
        );
        assert_eq!(prefix_successor([0xff; 8]), None);
    }
}
