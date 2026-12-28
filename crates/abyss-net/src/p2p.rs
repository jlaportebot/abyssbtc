//! One persistent outbound P2P connection to Bitcoin Core.
//!
//! The connection is owned by a supervisor task that reconnects with backoff.
//! Blocks and transactions are handed through as raw payloads, never decoded.
//! Requests are pipelined (at most `max_in_flight` outstanding per connection)
//! and results are matched by hash, so a stream yields items in the order the
//! peer serves them.

mod frame;
mod msg;
mod session;
#[cfg(test)]
mod tests;

pub use frame::MAINNET_MAGIC;

use bitcoin::block::Header;
use bitcoin::hashes::Hash;
use bitcoin::{BlockHash, Txid, Wtxid};
use bytes::Bytes;
use std::future::Future;
use std::marker::PhantomData;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit, Semaphore};
use tokio::time::{timeout, Instant};
use tokio_stream::Stream;

const DEFAULT_MAX_IN_FLIGHT: usize = 16;
const DEFAULT_COMMAND_CAPACITY: usize = 64;
const DEFAULT_EVENT_CAPACITY: usize = 256;
const DEFAULT_FRAME_CAPACITY: usize = 4;
const BACKOFF_RESET_AFTER: Duration = Duration::from_secs(30);

/// Tunables for [`connect`].
#[derive(Debug, Clone)]
pub struct P2pConfig {
    /// Network magic (mainnet by default).
    pub magic: [u8; 4],
    /// Outstanding `getdata` requests allowed per connection.
    pub max_in_flight: usize,
    /// Time between our pings.
    pub ping_interval: Duration,
    /// How long a ping may stay unanswered before the peer is declared dead.
    pub ping_timeout: Duration,
    /// TCP connect timeout.
    pub connect_timeout: Duration,
    /// Version handshake timeout.
    pub handshake_timeout: Duration,
    /// Per-message write timeout.
    pub write_timeout: Duration,
    /// Timeout of [`P2pHandle::get_headers`].
    pub request_timeout: Duration,
    /// First reconnect delay; doubles up to `backoff_max`.
    pub backoff_initial: Duration,
    /// Reconnect delay ceiling.
    pub backoff_max: Duration,
    /// Capacity of the event channel (backpressure point).
    pub event_capacity: usize,
    /// Capacity of the request channel.
    pub command_capacity: usize,
    /// Frames the reader may queue ahead of the session loop.
    pub frame_capacity: usize,
}

impl Default for P2pConfig {
    fn default() -> Self {
        Self {
            magic: MAINNET_MAGIC,
            max_in_flight: DEFAULT_MAX_IN_FLIGHT,
            ping_interval: Duration::from_secs(120),
            ping_timeout: Duration::from_secs(60),
            connect_timeout: Duration::from_secs(10),
            handshake_timeout: Duration::from_secs(15),
            write_timeout: Duration::from_secs(30),
            request_timeout: Duration::from_secs(30),
            backoff_initial: Duration::from_secs(1),
            backoff_max: Duration::from_secs(60),
            event_capacity: DEFAULT_EVENT_CAPACITY,
            command_capacity: DEFAULT_COMMAND_CAPACITY,
            frame_capacity: DEFAULT_FRAME_CAPACITY,
        }
    }
}

/// P2P request failure.
#[derive(Debug, thiserror::Error)]
pub enum P2pError {
    /// No live connection when the request was issued.
    #[error("p2p peer not connected")]
    NotConnected,
    /// The connection dropped while the request was outstanding.
    #[error("p2p connection lost before the reply arrived")]
    Disconnected,
    /// The peer does not have the object.
    #[error("peer does not have {hash}")]
    NotFound {
        /// Hash in display order.
        hash: String,
    },
    /// No answer within the request timeout.
    #[error("p2p request timed out")]
    Timeout,
    /// The client was shut down.
    #[error("p2p client closed")]
    Closed,
}

/// Transaction announcement; with BIP339 negotiated Core announces wtxids.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TxInvItem {
    /// Announced by txid (`MSG_TX`).
    Txid(Txid),
    /// Announced by wtxid (`MSG_WTX`).
    Wtxid(Wtxid),
}

/// Events from the peer.
#[derive(Debug, Clone)]
pub enum P2pEvent {
    /// Handshake completed.
    Connected {
        /// Peer protocol version.
        version: i32,
        /// Peer service bits.
        services: u64,
        /// Peer user agent.
        user_agent: String,
        /// Peer chain height at connect time.
        start_height: i32,
    },
    /// The connection ended (a reconnect is scheduled).
    Disconnected {
        /// Cause.
        reason: String,
    },
    /// Unsolicited `headers` (new block announcements after `sendheaders`).
    Headers(Vec<Header>),
    /// Block hashes announced via `inv` (peer ignored `sendheaders`): follow with
    /// [`P2pHandle::get_headers`].
    BlockInv(Vec<BlockHash>),
    /// Transaction announcements, including BIP35 mempool batches.
    TxInv(Vec<TxInvItem>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum FetchKind {
    Block,
    Tx,
    Wtx,
}

impl FetchKind {
    pub(crate) fn inv_type(self) -> u32 {
        match self {
            Self::Block => msg::MSG_WITNESS_BLOCK,
            Self::Tx => msg::MSG_WITNESS_TX,
            Self::Wtx => msg::MSG_WTX,
        }
    }
}

pub(crate) type Reply = (
    Result<([u8; 32], Bytes), P2pError>,
    Option<OwnedSemaphorePermit>,
);

pub(crate) enum Request {
    Fetch {
        kind: FetchKind,
        hash: [u8; 32],
        reply: mpsc::Sender<Reply>,
        permit: OwnedSemaphorePermit,
    },
    Headers {
        locator: Vec<BlockHash>,
        stop: Option<BlockHash>,
        reply: oneshot::Sender<Result<Vec<Header>, P2pError>>,
    },
    Mempool {
        reply: oneshot::Sender<Result<(), P2pError>>,
    },
}

/// Results of a pipelined fetch, in the order the peer serves them.
///
/// Each item holds an in-flight slot until it is taken from the stream, so a
/// slow consumer throttles the requests instead of buffering unboundedly.
pub struct ReplyStream<K> {
    rx: mpsc::Receiver<Reply>,
    key: PhantomData<fn() -> K>,
}

impl<K: Hash<Bytes = [u8; 32]>> ReplyStream<K> {
    /// Next result, or `None` once every requested item has been delivered.
    pub async fn next(&mut self) -> Option<Result<(K, Bytes), P2pError>> {
        let (result, permit) = self.rx.recv().await?;
        drop(permit);
        Some(convert(result))
    }
}

fn convert<K: Hash<Bytes = [u8; 32]>>(
    result: Result<([u8; 32], Bytes), P2pError>,
) -> Result<(K, Bytes), P2pError> {
    result.map(|(hash, payload)| (K::from_byte_array(hash), payload))
}

impl<K: Hash<Bytes = [u8; 32]>> Stream for ReplyStream<K> {
    type Item = Result<(K, Bytes), P2pError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx).map(|item| {
            item.map(|(result, permit)| {
                drop(permit);
                convert(result)
            })
        })
    }
}

/// Clonable handle to the supervised connection.
#[derive(Clone)]
pub struct P2pHandle {
    requests: mpsc::Sender<Request>,
    in_flight: Arc<Semaphore>,
    max_in_flight: usize,
    request_timeout: Duration,
}

impl P2pHandle {
    /// Fetch raw serialized blocks (`MSG_WITNESS_BLOCK`), pipelined.
    pub fn get_blocks(&self, hashes: &[BlockHash]) -> ReplyStream<BlockHash> {
        self.fetch(
            FetchKind::Block,
            hashes.iter().map(|h| h.to_byte_array()).collect(),
        )
    }

    /// Fetch raw transactions by txid (`MSG_WITNESS_TX`), pipelined.
    pub fn get_txs(&self, txids: &[Txid]) -> ReplyStream<Txid> {
        self.fetch(
            FetchKind::Tx,
            txids.iter().map(|h| h.to_byte_array()).collect(),
        )
    }

    /// Fetch raw transactions by wtxid (`MSG_WTX`), pipelined.
    pub fn get_txs_by_wtxid(&self, wtxids: &[Wtxid]) -> ReplyStream<Wtxid> {
        self.fetch(
            FetchKind::Wtx,
            wtxids.iter().map(|h| h.to_byte_array()).collect(),
        )
    }

    /// Fetch one raw block.
    ///
    /// # Errors
    /// [`P2pError`] on disconnect, `notfound` or shutdown.
    pub async fn get_block(&self, hash: &BlockHash) -> Result<Bytes, P2pError> {
        let mut stream = self.get_blocks(std::slice::from_ref(hash));
        stream
            .next()
            .await
            .unwrap_or(Err(P2pError::Closed))
            .map(|(_, bytes)| bytes)
    }

    /// Fetch one raw transaction by txid.
    ///
    /// # Errors
    /// [`P2pError`] on disconnect, `notfound` or shutdown.
    pub async fn get_tx(&self, txid: &Txid) -> Result<Bytes, P2pError> {
        let mut stream = self.get_txs(std::slice::from_ref(txid));
        stream
            .next()
            .await
            .unwrap_or(Err(P2pError::Closed))
            .map(|(_, bytes)| bytes)
    }

    /// Request headers after the first locator hash the peer knows, up to `stop`.
    ///
    /// # Errors
    /// [`P2pError::Timeout`] after `request_timeout`, or a connection error.
    pub async fn get_headers(
        &self,
        locator: &[BlockHash],
        stop: Option<BlockHash>,
    ) -> Result<Vec<Header>, P2pError> {
        let (reply, rx) = oneshot::channel();
        let request = Request::Headers {
            locator: locator.to_vec(),
            stop,
            reply,
        };
        self.round_trip(request, rx).await
    }

    /// Send BIP35 `mempool`; the announcements arrive as [`P2pEvent::TxInv`].
    ///
    /// # Errors
    /// [`P2pError`] when not connected or shut down.
    pub async fn request_mempool(&self) -> Result<(), P2pError> {
        let (reply, rx) = oneshot::channel();
        self.round_trip(Request::Mempool { reply }, rx).await
    }

    async fn round_trip<T>(
        &self,
        request: Request,
        rx: oneshot::Receiver<Result<T, P2pError>>,
    ) -> Result<T, P2pError> {
        self.requests
            .send(request)
            .await
            .map_err(|_| P2pError::Closed)?;
        match timeout(self.request_timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(P2pError::Closed),
            Err(_) => Err(P2pError::Timeout),
        }
    }

    fn fetch<K>(&self, kind: FetchKind, hashes: Vec<[u8; 32]>) -> ReplyStream<K> {
        let (tx, rx) = mpsc::channel(self.max_in_flight);
        let (requests, slots) = (self.requests.clone(), self.in_flight.clone());
        tokio::spawn(feed_requests(kind, hashes, requests, slots, tx));
        ReplyStream {
            rx,
            key: PhantomData,
        }
    }
}

async fn feed_requests(
    kind: FetchKind,
    hashes: Vec<[u8; 32]>,
    requests: mpsc::Sender<Request>,
    slots: Arc<Semaphore>,
    reply: mpsc::Sender<Reply>,
) {
    for hash in hashes {
        let Ok(permit) = slots.clone().acquire_owned().await else {
            return;
        };
        if reply.is_closed() {
            return;
        }
        let request = Request::Fetch {
            kind,
            hash,
            reply: reply.clone(),
            permit,
        };
        if requests.send(request).await.is_err() {
            let _ = reply.send((Err(P2pError::Closed), None)).await;
            return;
        }
    }
}

/// Source of fresh transports for the supervisor.
pub(crate) trait Dialer: Send + 'static {
    type Io: AsyncRead + AsyncWrite + Unpin + Send + 'static;
    fn dial(&mut self) -> impl Future<Output = std::io::Result<Self::Io>> + Send;
}

struct TcpDialer {
    addr: SocketAddr,
    connect_timeout: Duration,
}

impl Dialer for TcpDialer {
    type Io = tokio::net::TcpStream;

    async fn dial(&mut self) -> std::io::Result<Self::Io> {
        let connect = tokio::net::TcpStream::connect(self.addr);
        let stream = timeout(self.connect_timeout, connect)
            .await
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
        stream.set_nodelay(true)?;
        Ok(stream)
    }
}

/// Start a supervised connection to `addr` and return immediately.
///
/// The handle can be used right away; requests issued while disconnected fail
/// with [`P2pError::NotConnected`]. Dropping every handle stops the supervisor.
#[must_use]
pub fn connect(addr: SocketAddr, cfg: P2pConfig) -> (P2pHandle, mpsc::Receiver<P2pEvent>) {
    let dialer = TcpDialer {
        addr,
        connect_timeout: cfg.connect_timeout,
    };
    spawn_supervisor(dialer, cfg)
}

pub(crate) fn spawn_supervisor<D: Dialer>(
    dialer: D,
    cfg: P2pConfig,
) -> (P2pHandle, mpsc::Receiver<P2pEvent>) {
    let (requests_tx, requests_rx) = mpsc::channel(cfg.command_capacity);
    let (events_tx, events_rx) = mpsc::channel(cfg.event_capacity);
    let handle = P2pHandle {
        requests: requests_tx,
        in_flight: Arc::new(Semaphore::new(cfg.max_in_flight)),
        max_in_flight: cfg.max_in_flight,
        request_timeout: cfg.request_timeout,
    };
    tokio::spawn(supervise(dialer, cfg, requests_rx, events_tx));
    (handle, events_rx)
}

fn reject(request: Request) {
    match request {
        Request::Fetch { reply, permit, .. } => {
            let _ = reply.try_send((Err(P2pError::NotConnected), Some(permit)));
        }
        Request::Headers { reply, .. } => {
            let _ = reply.send(Err(P2pError::NotConnected));
        }
        Request::Mempool { reply } => {
            let _ = reply.send(Err(P2pError::NotConnected));
        }
    }
}

/// Drive `work` while failing any request that arrives; `None` if all handles dropped.
async fn while_rejecting<F: Future>(
    requests: &mut mpsc::Receiver<Request>,
    work: F,
) -> Option<F::Output> {
    tokio::pin!(work);
    loop {
        tokio::select! {
            out = &mut work => return Some(out),
            request = requests.recv() => match request {
                Some(request) => reject(request),
                None => return None,
            },
        }
    }
}

async fn supervise<D: Dialer>(
    mut dialer: D,
    cfg: P2pConfig,
    mut requests: mpsc::Receiver<Request>,
    events: mpsc::Sender<P2pEvent>,
) {
    let mut backoff = cfg.backoff_initial;
    loop {
        let Some(dialed) = while_rejecting(&mut requests, dialer.dial()).await else {
            return;
        };
        match dialed {
            Ok(io) => {
                let started = Instant::now();
                match session::run(io, &cfg, &mut requests, &events).await {
                    session::SessionEnd::Closed => return,
                    session::SessionEnd::Lost {
                        reason,
                        was_connected,
                    } => {
                        tracing::warn!(%reason, "p2p session ended");
                        if was_connected {
                            let _ = events.send(P2pEvent::Disconnected { reason }).await;
                        }
                        if started.elapsed() >= BACKOFF_RESET_AFTER {
                            backoff = cfg.backoff_initial;
                        }
                    }
                }
            }
            Err(e) => tracing::warn!(error = %e, "p2p dial failed"),
        }
        if while_rejecting(&mut requests, tokio::time::sleep(backoff))
            .await
            .is_none()
        {
            return;
        }
        backoff = (backoff * 2).min(cfg.backoff_max);
    }
}
