//! `abyss` server binary.

use abyss_chain::{Chain, EngineConfig};
use abyss_server::demo::{demo_label_set, DemoExplorer};
use abyss_server::{serve, AppState, ServerConfig};
use anyhow::Context;
use clap::Parser;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use tokio::net::TcpListener;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Abyss: a local, fast Bitcoin block explorer.
#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    /// TOML configuration file.
    #[arg(long)]
    config: Option<PathBuf>,
    /// Listen address (overrides the config).
    #[arg(long)]
    listen: Option<SocketAddr>,
    /// Built frontend directory (overrides the config).
    #[arg(long)]
    static_dir: Option<PathBuf>,
    /// Serve a deterministic demo chain instead of a real engine.
    #[arg(long)]
    demo: bool,
}

fn load_config(cli: &Cli) -> anyhow::Result<ServerConfig> {
    let mut cfg = match &cli.config {
        Some(path) => ServerConfig::load(path)
            .with_context(|| format!("failed to load config {}", path.display()))?,
        None => ServerConfig::default(),
    };
    if let Some(listen) = cli.listen {
        cfg.listen = listen;
    }
    if let Some(dir) = &cli.static_dir {
        cfg.static_dir = Some(dir.clone());
    }
    Ok(cfg)
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(error = %err, "failed to listen for SIGINT");
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    tracing::info!("shutdown signal received");
}

async fn bind(cfg: &ServerConfig) -> anyhow::Result<TcpListener> {
    TcpListener::bind(cfg.listen)
        .await
        .with_context(|| format!("failed to bind {}", cfg.listen))
}

async fn run_demo(cfg: &ServerConfig) -> anyhow::Result<()> {
    let demo = Arc::new(DemoExplorer::new());
    let state = AppState::with_label_sets(demo, cfg, vec![demo_label_set()]);
    let listener = bind(cfg).await?;
    tracing::info!(addr = %cfg.listen, "abyss listening (demo chain)");
    serve(listener, state, cfg, shutdown_signal())
        .await
        .context("server error")
}

async fn start_chain(cfg: &ServerConfig) -> anyhow::Result<Arc<Chain>> {
    let engine = EngineConfig::from_toml(&cfg.engine).context("invalid [engine] config")?;
    let started = Instant::now();
    let chain = Chain::start(engine)
        .await
        .context("failed to start the chain engine")?;
    tracing::info!(
        elapsed_ms = started.elapsed().as_millis() as u64,
        "engine started"
    );
    Ok(chain)
}

async fn run_live(cfg: &ServerConfig) -> anyhow::Result<()> {
    let chain = start_chain(cfg).await?;
    let listener = match bind(cfg).await {
        Ok(listener) => listener,
        Err(err) => {
            chain.shutdown();
            return Err(err);
        }
    };
    let state = AppState::new(Arc::clone(&chain), cfg);
    tracing::info!(addr = %cfg.listen, "abyss listening");
    let result = serve(listener, state, cfg, shutdown_signal()).await;
    chain.shutdown();
    result.context("server error")
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let cli = Cli::parse();
    let cfg = load_config(&cli)?;
    if cli.demo {
        return run_demo(&cfg).await;
    }
    run_live(&cfg).await
}
