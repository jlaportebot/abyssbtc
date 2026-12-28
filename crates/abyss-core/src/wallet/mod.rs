//! The wallet view from an extended public key (`POST /api/wallet`), pure parts only.
//!
//! * [`key`]: reading the key, refusing secrets, deriving the scripts.
//! * [`gap`]: which addresses to look at, and when to stop.
//! * [`query`]: what one request asks for.

pub mod gap;
pub mod key;
pub mod query;
