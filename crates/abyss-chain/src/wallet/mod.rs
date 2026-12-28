//! The wallet view from an extended public key (`POST /api/wallet`).
//!
//! Discovery ([`discover`]) finds the used addresses, their histories come from the cache, the
//! store or one group scan ([`query`]), and [`assemble`] adds them up as of one block.

mod answer;
mod discover;
mod merge;
mod query;

#[cfg(test)]
mod tests;

pub use abyss_store::AddressEntry;
pub use answer::{assemble, History, WalletHead};
