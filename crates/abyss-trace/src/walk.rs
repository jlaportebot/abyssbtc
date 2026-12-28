//! The breadth-first walk and its event stream.

use crate::finalize::finalize;
use crate::graph::{Graph, GraphLimits, Reach};
use crate::params::{Direction, TraceParams};
use crate::source::TraceSource;
use abyss_core::api::{GraphFragment, Outspend, TraceProgress, TxDetail};
use abyss_core::{ExplorerError, Txid};
use futures_util::stream::{FuturesUnordered, StreamExt};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::{Instant, Sleep};

/// Events buffered before the walk waits for the consumer.
const EVENT_CHANNEL_CAPACITY: usize = 32;
/// Flush a fragment once this many nodes and edges are waiting.
const FLUSH_ITEMS: usize = 256;
/// Flush a fragment when anything has waited this long.
const FLUSH_INTERVAL: Duration = Duration::from_millis(100);
/// Progress is sent at most this often between level ends.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);
/// Node cap per fragment.
const FRAGMENT_NODES: usize = 1000;
/// Node id of the root.
const ROOT_ID: u32 = 0;

/// One message of the trace stream. The stream always ends with [`TraceEvent::Done`].
#[derive(Debug, Clone, PartialEq)]
pub enum TraceEvent {
    /// New or updated nodes and new edges; clients merge nodes by id.
    Graph(GraphFragment),
    /// Counters so far.
    Progress(TraceProgress),
    /// The walk is over.
    Done,
}

/// Validate params, fetch the root, then spawn the walk and return its event stream.
///
/// # Errors
/// [`ExplorerError::BadRequest`] for invalid params; the root fetch error as-is (e.g. `NotFound`).
pub async fn start_trace<S: TraceSource>(
    source: Arc<S>,
    params: TraceParams,
) -> Result<mpsc::Receiver<TraceEvent>, ExplorerError> {
    params.validate()?;
    let root = source.tx(params.root).await?;
    let (sender, receiver) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
    tokio::spawn(async move {
        let mut walk = Walk::new(root, &params, sender);
        if walk.run(&*source, &params).await.is_err() {
            tracing::debug!("trace receiver dropped; walk stopped");
        }
    });
    Ok(receiver)
}

/// The receiver went away.
struct Closed;

/// Why a level stopped.
#[derive(PartialEq, Eq)]
enum LevelEnd {
    Done,
    Capped,
    TimedOut,
}

/// One expansion request.
struct Task {
    id: u32,
    txid: Txid,
    reach: Reach,
    is_root: bool,
}

type Fetch = Result<(Arc<TxDetail>, Option<Arc<[Outspend]>>), ExplorerError>;

struct Walk {
    graph: Graph,
    sender: mpsc::Sender<TraceEvent>,
    root: Option<Arc<TxDetail>>,
    root_reach: Reach,
    last_flush: Instant,
    last_progress: Instant,
}

impl Walk {
    fn new(root: Arc<TxDetail>, params: &TraceParams, sender: mpsc::Sender<TraceEvent>) -> Self {
        let limits = GraphLimits {
            max_depth: params.depth,
            max_nodes: params.max_nodes as usize,
            min_value: params.min_value,
        };
        let mut graph = Graph::new(&root, limits);
        graph.discovered.clear();
        let root_reach = Reach {
            forward: params.direction != Direction::Backward,
            backward: params.direction != Direction::Forward,
        };
        let now = Instant::now();
        Self {
            graph,
            sender,
            root: Some(root),
            root_reach,
            last_flush: now,
            last_progress: now,
        }
    }

    async fn run<S: TraceSource>(
        &mut self,
        source: &S,
        params: &TraceParams,
    ) -> Result<(), Closed> {
        let deadline = tokio::time::sleep(params.time_budget);
        tokio::pin!(deadline);
        let mut level = vec![ROOT_ID];
        while !level.is_empty() {
            let end = self
                .run_level(source, &level, params.concurrency, &mut deadline)
                .await?;
            self.flush().await?;
            self.send_progress().await?;
            if end != LevelEnd::Done {
                break;
            }
            level = std::mem::take(&mut self.graph.discovered);
        }
        self.finish().await
    }

    async fn finish(&mut self) -> Result<(), Closed> {
        finalize(&mut self.graph);
        for fragment in self.graph.take_fragments(FRAGMENT_NODES) {
            self.send(TraceEvent::Graph(fragment)).await?;
        }
        self.send_progress().await?;
        self.send(TraceEvent::Done).await
    }

    async fn run_level<S: TraceSource>(
        &mut self,
        source: &S,
        queue: &[u32],
        concurrency: usize,
        deadline: &mut Pin<&mut Sleep>,
    ) -> Result<LevelEnd, Closed> {
        let mut in_flight = FuturesUnordered::new();
        let watcher = self.sender.clone();
        let mut next = 0;
        loop {
            while in_flight.len() < concurrency && next < queue.len() {
                let id = queue[next];
                if self.graph.is_full() && id != ROOT_ID {
                    break;
                }
                next += 1;
                in_flight.push(self.fetch(source, self.task(id)));
            }
            if in_flight.is_empty() {
                let capped = self.graph.is_full() && next < queue.len();
                self.graph.truncated |= capped;
                return Ok(if capped {
                    LevelEnd::Capped
                } else {
                    LevelEnd::Done
                });
            }
            tokio::select! {
                biased;
                () = watcher.closed() => return Err(Closed),
                () = &mut *deadline => return Ok(LevelEnd::TimedOut),
                Some((id, result)) = in_flight.next() => {
                    self.apply(id, result);
                    self.flush_if_due().await?;
                }
            }
        }
    }

    fn task(&self, id: u32) -> Task {
        let txid = self.graph.nodes[id as usize]
            .node
            .txid
            .expect("expandable nodes are tx nodes, which carry a txid");
        Task {
            id,
            txid,
            reach: self.graph.reach(id, self.root_reach),
            is_root: id == ROOT_ID,
        }
    }

    fn fetch<'a, S: TraceSource>(
        &mut self,
        source: &'a S,
        task: Task,
    ) -> impl std::future::Future<Output = (u32, Fetch)> + 'a {
        let known = if task.is_root { self.root.take() } else { None };
        async move { (task.id, fetch_tx(source, &task, known).await) }
    }

    fn apply(&mut self, id: u32, result: Fetch) {
        let (detail, spends) = match result {
            Ok(fetched) => fetched,
            Err(error) => {
                tracing::warn!(node = id, %error, "trace expansion failed");
                self.graph.errors += 1;
                return;
            }
        };
        self.graph.apply_fetched(id, &detail);
        if self.graph.is_stop_node(id) {
            return;
        }
        let reach = self.graph.reach(id, self.root_reach);
        if let (true, Some(spends)) = (reach.forward, spends.as_deref()) {
            self.graph.expand_forward(id, spends);
        }
        if reach.backward {
            self.graph.expand_backward(id);
        }
    }

    async fn flush_if_due(&mut self) -> Result<(), Closed> {
        let pending = self.graph.pending_items();
        if pending >= FLUSH_ITEMS || (pending > 0 && self.last_flush.elapsed() >= FLUSH_INTERVAL) {
            self.flush().await?;
        }
        if self.last_progress.elapsed() >= PROGRESS_INTERVAL {
            self.send_progress().await?;
        }
        Ok(())
    }

    async fn flush(&mut self) -> Result<(), Closed> {
        self.last_flush = Instant::now();
        if self.graph.pending_items() == 0 {
            return Ok(());
        }
        for fragment in self.graph.take_fragments(FRAGMENT_NODES) {
            self.send(TraceEvent::Graph(fragment)).await?;
        }
        Ok(())
    }

    async fn send_progress(&mut self) -> Result<(), Closed> {
        self.last_progress = Instant::now();
        let progress = TraceProgress {
            nodes: self.graph.nodes.len() as u32,
            edges: self.graph.edges.len() as u32,
            frontier: self.graph.frontier,
            errors: self.graph.errors,
            truncated: self.graph.truncated,
        };
        self.send(TraceEvent::Progress(progress)).await
    }

    async fn send(&self, event: TraceEvent) -> Result<(), Closed> {
        self.sender.send(event).await.map_err(|_| Closed)
    }
}

/// Fetch a tx and, when the walk needs to follow its outputs, its outspends.
async fn fetch_tx<S: TraceSource>(source: &S, task: &Task, known: Option<Arc<TxDetail>>) -> Fetch {
    let detail = match known {
        Some(detail) => detail,
        None => source.tx(task.txid).await?,
    };
    let is_stop = !task.is_root && is_stop_tx(&detail);
    if !task.reach.forward || is_stop {
        return Ok((detail, None));
    }
    let spends = source.outspends(task.txid).await?;
    Ok((detail, Some(spends)))
}

fn is_stop_tx(detail: &TxDetail) -> bool {
    crate::heuristics::is_coinjoin(detail) || crate::heuristics::is_exchange_like(detail)
}
