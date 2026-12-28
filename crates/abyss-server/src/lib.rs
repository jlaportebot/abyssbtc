//! Abyss HTTP/SSE server, generic over the chain engine ([`abyss_core::Explorer`]).
//!
//! [`app`] builds the router; [`serve`] runs it with graceful shutdown.
//! [`demo::DemoExplorer`] is a deterministic in-memory engine for `--demo`
//! and tests.

mod balances;
pub mod cache;
mod chain_data;
pub mod config;
mod connections;
mod csp;
mod days;
pub mod demo;
mod demo_balances;
mod demo_flows;
mod demo_wallet;
pub mod error;
pub mod export;
mod export_cells;
mod export_history;
mod export_routes;
mod export_stream;
mod exposure;
mod flows;
mod guard;
mod history_routes;
mod lease;
pub mod memory;
pub mod metrics;
mod openapi;
mod packs;
mod pool_routes;
mod prerender;
mod profile_routes;
mod replacement_routes;
pub mod routes;
mod security;
mod sse;
pub mod state;
pub mod static_files;
mod trace;
mod wallet;
mod watch;

pub use config::{ConfigError, ServerConfig};
pub use connections::HEADER_READ_TIMEOUT;
pub use state::AppState;

use abyss_core::Explorer;
use axum::middleware::from_fn_with_state;
use axum::Router;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

/// Build the full router: routes plus the request guard (load shedding,
/// timeout, metrics) configured from `cfg`.
pub fn app<E: Explorer>(state: Arc<AppState<E>>, cfg: &ServerConfig) -> Router {
    let guard = guard::Guard::new(
        cfg.max_concurrent_requests,
        cfg.request_timeout(),
        Arc::clone(state.metrics()),
    );
    let policy = csp::policy(state.statics.index_page());
    routes::router::<E>()
        .with_state(state)
        .layer(from_fn_with_state(guard, guard::guard))
        .layer(from_fn_with_state(
            security::Security::new(&cfg.allowed_hosts, policy),
            security::enforce,
        ))
}

/// Serve `state` on `listener` until `shutdown` resolves, then close SSE
/// streams and drain the open connections.
///
/// # Errors
/// None at present; the signature leaves room for listener errors.
pub async fn serve<E: Explorer>(
    listener: TcpListener,
    state: Arc<AppState<E>>,
    cfg: &ServerConfig,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    serve_with_head_timeout(listener, state, cfg, HEADER_READ_TIMEOUT, shutdown).await
}

/// [`serve`] with another limit than [`HEADER_READ_TIMEOUT`] on request heads.
///
/// # Errors
/// As [`serve`].
pub async fn serve_with_head_timeout<E: Explorer>(
    listener: TcpListener,
    state: Arc<AppState<E>>,
    cfg: &ServerConfig,
    head_timeout: Duration,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let router = app(Arc::clone(&state), cfg);
    let signalled = async move {
        shutdown.await;
        state.begin_shutdown();
    };
    connections::run(listener, router, head_timeout, signalled).await;
    Ok(())
}
