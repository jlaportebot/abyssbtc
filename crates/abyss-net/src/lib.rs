//! Network clients for Bitcoin Core (see docs/ARCHITECTURE.md §3).
//!
//! * [`rpc`]: keep-alive JSON-RPC client with a bounded connection pool.
//! * [`p2p`]: one persistent P2P connection serving raw blocks, raw
//!   transactions, headers and mempool announcements.

pub mod lane;
pub mod p2p;
pub mod rpc;

pub use lane::{in_lane, inherit_lane, Lane};
pub use p2p::{connect, P2pConfig, P2pError, P2pEvent, P2pHandle, ReplyStream, TxInvItem};
pub use rpc::{RpcClient, RpcConfig, RpcError, SpentDecodeError, SpentOutput, SpentOutputs};
