//! One live P2P session: handshake, then a single task multiplexing frames,
//! requests and keep-alive pings.

use super::frame::{self, read_frame, Frame, FrameError};
use super::msg::{self, InvItem, MSG_BLOCK, MSG_TX, MSG_WTX};
use super::{FetchKind, P2pConfig, P2pError, P2pEvent, Reply, Request, TxInvItem};
use bitcoin::block::Header;
use bitcoin::hashes::Hash;
use bitcoin::{BlockHash, Txid, Wtxid};
use bytes::Bytes;
use rustc_hash::FxHashMap;
use std::collections::VecDeque;
use std::time::Duration;
use tokio::io::{split, AsyncRead, AsyncWrite, AsyncWriteExt, WriteHalf};
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit};
use tokio::task::JoinHandle;
use tokio::time::{sleep_until, timeout, Instant};

/// Why a session ended.
pub(crate) enum SessionEnd {
    /// Every handle was dropped; the supervisor should stop.
    Closed,
    /// The connection failed.
    Lost {
        /// Human-readable cause.
        reason: String,
        /// True if the handshake had completed (a `Connected` event was sent).
        was_connected: bool,
    },
}

struct Waiter {
    reply: mpsc::Sender<Reply>,
    permit: OwnedSemaphorePermit,
}

type HeadersReply = oneshot::Sender<Result<Vec<Header>, P2pError>>;

struct Outstanding {
    nonce: u64,
    deadline: Instant,
}

struct State {
    fetches: FxHashMap<(FetchKind, [u8; 32]), VecDeque<Waiter>>,
    headers: VecDeque<HeadersReply>,
    ping: Option<Outstanding>,
    next_ping: Instant,
    next_nonce: u64,
}

impl State {
    fn new(ping_interval: Duration) -> Self {
        Self {
            fetches: FxHashMap::default(),
            headers: VecDeque::new(),
            ping: None,
            next_ping: Instant::now() + ping_interval,
            next_nonce: msg::nonce_seed(),
        }
    }

    fn complete(&mut self, key: (FetchKind, [u8; 32]), result: Result<Bytes, P2pError>) -> bool {
        let Some(queue) = self.fetches.get_mut(&key) else {
            return false;
        };
        let Some(waiter) = queue.pop_front() else {
            return false;
        };
        if queue.is_empty() {
            self.fetches.remove(&key);
        }
        let item = result.map(|payload| (key.1, payload));
        if waiter.reply.try_send((item, Some(waiter.permit))).is_err() {
            tracing::debug!("p2p reply dropped: consumer gone");
        }
        true
    }

    fn fail_all(&mut self, make_error: fn() -> P2pError) {
        for (_, queue) in self.fetches.drain() {
            for waiter in queue {
                let _ = waiter
                    .reply
                    .try_send((Err(make_error()), Some(waiter.permit)));
            }
        }
        for reply in self.headers.drain(..) {
            let _ = reply.send(Err(make_error()));
        }
    }

    fn pop_headers_waiter(&mut self) -> Option<HeadersReply> {
        while let Some(reply) = self.headers.pop_front() {
            if !reply.is_closed() {
                return Some(reply);
            }
        }
        None
    }
}

type Writer<Io> = WriteHalf<Io>;

async fn send<Io: AsyncWrite>(
    w: &mut Writer<Io>,
    cfg: &P2pConfig,
    command: &str,
    payload: &[u8],
) -> Result<(), String> {
    let bytes = frame::encode(cfg.magic, command, payload);
    let write = async {
        w.write_all(&bytes).await?;
        w.flush().await
    };
    match timeout(cfg.write_timeout, write).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(format!("write {command} failed: {e}")),
        Err(_) => Err(format!("write {command} timed out")),
    }
}

async fn handshake<Io: AsyncRead + AsyncWrite + Unpin>(
    r: &mut tokio::io::ReadHalf<Io>,
    w: &mut Writer<Io>,
    cfg: &P2pConfig,
) -> Result<msg::PeerVersion, String> {
    send(w, cfg, "version", &msg::version_payload(msg::nonce_seed())).await?;
    let mut peer = None;
    loop {
        let frame = read_frame(r, cfg.magic).await.map_err(|e| e.to_string())?;
        match frame.name() {
            b"version" => {
                peer = Some(
                    msg::parse_version(&frame.payload).map_err(|e| format!("bad version: {e}"))?,
                );
                send(w, cfg, "wtxidrelay", &[]).await?;
                send(w, cfg, "sendaddrv2", &[]).await?;
                send(w, cfg, "verack", &[]).await?;
            }
            b"verack" => break,
            _ => {}
        }
    }
    let peer = peer.ok_or_else(|| "peer sent verack before version".to_owned())?;
    send(w, cfg, "sendheaders", &[]).await?;
    Ok(peer)
}

fn spawn_reader<Io: AsyncRead + Send + 'static>(
    mut reader: tokio::io::ReadHalf<Io>,
    magic: [u8; 4],
    capacity: usize,
) -> (JoinHandle<()>, mpsc::Receiver<Result<Frame, FrameError>>) {
    let (tx, rx) = mpsc::channel(capacity);
    let task = tokio::spawn(async move {
        loop {
            let frame = read_frame(&mut reader, magic).await;
            let failed = frame.is_err();
            if tx.send(frame).await.is_err() || failed {
                return;
            }
        }
    });
    (task, rx)
}

/// Run one connection to completion.
pub(crate) async fn run<Io>(
    io: Io,
    cfg: &P2pConfig,
    requests: &mut mpsc::Receiver<Request>,
    events: &mpsc::Sender<P2pEvent>,
) -> SessionEnd
where
    Io: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut read_half, mut writer) = split(io);
    let shake = timeout(
        cfg.handshake_timeout,
        handshake::<Io>(&mut read_half, &mut writer, cfg),
    )
    .await;
    let peer = match shake {
        Ok(Ok(peer)) => peer,
        Ok(Err(reason)) => {
            return SessionEnd::Lost {
                reason,
                was_connected: false,
            }
        }
        Err(_) => {
            return SessionEnd::Lost {
                reason: "handshake timed out".into(),
                was_connected: false,
            }
        }
    };
    tracing::info!(user_agent = %peer.user_agent, height = peer.start_height, "p2p connected");
    let connected = P2pEvent::Connected {
        version: peer.version,
        services: peer.services,
        user_agent: peer.user_agent,
        start_height: peer.start_height,
    };
    let _ = events.send(connected).await;
    let (reader, mut frames) = spawn_reader::<Io>(read_half, cfg.magic, cfg.frame_capacity);
    let mut state = State::new(cfg.ping_interval);
    let outcome = event_loop(&mut writer, &mut frames, requests, events, &mut state, cfg).await;
    reader.abort();
    state.fail_all(|| P2pError::Disconnected);
    match outcome {
        Ok(()) => SessionEnd::Closed,
        Err(reason) => SessionEnd::Lost {
            reason,
            was_connected: true,
        },
    }
}

async fn event_loop<Io: AsyncWrite>(
    w: &mut Writer<Io>,
    frames: &mut mpsc::Receiver<Result<Frame, FrameError>>,
    requests: &mut mpsc::Receiver<Request>,
    events: &mpsc::Sender<P2pEvent>,
    state: &mut State,
    cfg: &P2pConfig,
) -> Result<(), String> {
    loop {
        let ping_wait = state.ping.as_ref().map(|p| p.deadline);
        let next_ping = state.next_ping;
        tokio::select! {
            frame = frames.recv() => match frame {
                Some(Ok(frame)) => handle_frame(w, cfg, events, state, frame).await?,
                Some(Err(e)) => return Err(e.to_string()),
                None => return Err("reader stopped".into()),
            },
            request = requests.recv() => match request {
                Some(request) => handle_request(w, cfg, state, request).await?,
                None => return Ok(()),
            },
            () = sleep_until(next_ping), if ping_wait.is_none() => {
                send_ping(w, cfg, state).await?;
            }
            () = sleep_until(ping_wait.unwrap_or(next_ping)), if ping_wait.is_some() => {
                return Err("ping timeout".into());
            }
        }
    }
}

async fn send_ping<Io: AsyncWrite>(
    w: &mut Writer<Io>,
    cfg: &P2pConfig,
    state: &mut State,
) -> Result<(), String> {
    state.next_nonce = state.next_nonce.wrapping_add(1);
    let nonce = state.next_nonce;
    send(w, cfg, "ping", &nonce.to_le_bytes()).await?;
    state.next_ping = Instant::now() + cfg.ping_interval;
    state.ping = Some(Outstanding {
        nonce,
        deadline: Instant::now() + cfg.ping_timeout,
    });
    Ok(())
}

async fn handle_request<Io: AsyncWrite>(
    w: &mut Writer<Io>,
    cfg: &P2pConfig,
    state: &mut State,
    request: Request,
) -> Result<(), String> {
    match request {
        Request::Fetch {
            kind,
            hash,
            reply,
            permit,
        } => {
            send(
                w,
                cfg,
                "getdata",
                &msg::encode_getdata(&[(kind.inv_type(), hash)]),
            )
            .await?;
            state
                .fetches
                .entry((kind, hash))
                .or_default()
                .push_back(Waiter { reply, permit });
        }
        Request::Headers {
            locator,
            stop,
            reply,
        } => {
            send(
                w,
                cfg,
                "getheaders",
                &msg::encode_getheaders(&locator, stop),
            )
            .await?;
            state.headers.push_back(reply);
        }
        Request::Mempool { reply } => {
            send(w, cfg, "mempool", &[]).await?;
            let _ = reply.send(Ok(()));
        }
    }
    Ok(())
}

async fn handle_frame<Io: AsyncWrite>(
    w: &mut Writer<Io>,
    cfg: &P2pConfig,
    events: &mpsc::Sender<P2pEvent>,
    state: &mut State,
    frame: Frame,
) -> Result<(), String> {
    let bad = |what: &str, e: msg::MsgError| format!("bad {what} message: {e}");
    match frame.name() {
        b"ping" => send(w, cfg, "pong", &frame.payload).await?,
        b"pong" => clear_ping(state, &frame.payload),
        b"block" => on_block(state, frame.payload),
        b"tx" => on_tx(state, frame.payload).map_err(|e| bad("tx", e))?,
        b"inv" => {
            let items = msg::parse_inv(&frame.payload).map_err(|e| bad("inv", e))?;
            emit_inv(events, &items).await;
        }
        b"notfound" => {
            let items = msg::parse_inv(&frame.payload).map_err(|e| bad("notfound", e))?;
            on_notfound(state, &items);
        }
        b"headers" => {
            let headers = msg::parse_headers(&frame.payload).map_err(|e| bad("headers", e))?;
            on_headers(events, state, headers).await;
        }
        _ => {}
    }
    Ok(())
}

fn clear_ping(state: &mut State, payload: &[u8]) {
    let matches = state
        .ping
        .as_ref()
        .is_some_and(|p| payload == p.nonce.to_le_bytes().as_slice());
    if matches {
        state.ping = None;
    }
}

fn on_block(state: &mut State, payload: Bytes) {
    let Some(hash) = msg::block_hash_of(&payload) else {
        tracing::debug!("ignoring block message shorter than a header");
        return;
    };
    if !state.complete((FetchKind::Block, hash.to_byte_array()), Ok(payload)) {
        tracing::debug!(%hash, "ignoring unsolicited block");
    }
}

fn on_tx(state: &mut State, payload: Bytes) -> Result<(), msg::MsgError> {
    let (txid, wtxid) = msg::tx_ids(&payload)?;
    if state.complete((FetchKind::Tx, txid.to_byte_array()), Ok(payload.clone())) {
        return Ok(());
    }
    if !state.complete((FetchKind::Wtx, wtxid.to_byte_array()), Ok(payload)) {
        tracing::debug!(%txid, "ignoring unsolicited tx");
    }
    Ok(())
}

fn on_notfound(state: &mut State, items: &[InvItem]) {
    for item in items {
        let kind = match item.kind {
            MSG_BLOCK => FetchKind::Block,
            MSG_TX => FetchKind::Tx,
            MSG_WTX => FetchKind::Wtx,
            _ => continue,
        };
        let hash = BlockHash::from_byte_array(item.hash).to_string();
        state.complete((kind, item.hash), Err(P2pError::NotFound { hash }));
    }
}

async fn on_headers(events: &mpsc::Sender<P2pEvent>, state: &mut State, headers: Vec<Header>) {
    if let Some(reply) = state.pop_headers_waiter() {
        let _ = reply.send(Ok(headers));
    } else if !headers.is_empty() {
        let _ = events.send(P2pEvent::Headers(headers)).await;
    }
}

async fn emit_inv(events: &mpsc::Sender<P2pEvent>, items: &[InvItem]) {
    let mut txs = Vec::new();
    let mut blocks = Vec::new();
    for item in items {
        match item.kind {
            MSG_TX => txs.push(TxInvItem::Txid(Txid::from_byte_array(item.hash))),
            MSG_WTX => txs.push(TxInvItem::Wtxid(Wtxid::from_byte_array(item.hash))),
            MSG_BLOCK => blocks.push(BlockHash::from_byte_array(item.hash)),
            _ => {}
        }
    }
    if !blocks.is_empty() {
        let _ = events.send(P2pEvent::BlockInv(blocks)).await;
    }
    if !txs.is_empty() {
        let _ = events.send(P2pEvent::TxInv(txs)).await;
    }
}
