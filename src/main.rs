mod error;
mod routes;
mod state;

use anyhow::{Context, Result};
use deadpool_postgres::{Config, Runtime};
use redis::aio::ConnectionManager;
use state::AppState;
use std::net::SocketAddr;
use tokio::net::TcpListener;
use tokio::signal;
use tokio_postgres::NoTls;
use tower_http::compression::CompressionLayer;
use tower_http::cors::{Any, CorsLayer};
use tower_http::trace::TraceLayer;
use tracing::{error, info};

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "gtfs_api=info,tower_http=info".into()),
        )
        .init();

    let db_url = std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@localhost:5432/gtfs".into());
    let bind_addr: SocketAddr = std::env::var("BIND_ADDR")
        .unwrap_or_else(|_| "0.0.0.0:3000".into())
        .parse()
        .context("invalid BIND_ADDR")?;

    let mut pg_cfg = Config::new();
    pg_cfg.url = Some(db_url);
    let pg = pg_cfg
        .create_pool(Some(Runtime::Tokio1), NoTls)
        .context("creating PostgreSQL pool")?;

    let tile38 = match std::env::var("TILE38_URL") {
        Ok(url) if !url.is_empty() => {
            let client = redis::Client::open(url.as_str()).context("invalid TILE38_URL")?;
            let mgr = ConnectionManager::new(client)
                .await
                .context("connecting to Tile38")?;
            info!("Connected to Tile38 live cache");
            Some(mgr)
        }
        _ => {
            info!("TILE38_URL not set; live Tile38 endpoints will return 503");
            None
        }
    };

    let state = AppState::new(pg, tile38);
    let app = routes::build_router(state)
        .layer(CompressionLayer::new())
        .layer(CorsLayer::new().allow_origin(Any).allow_methods(Any))
        .layer(TraceLayer::new_for_http());

    let listener = TcpListener::bind(bind_addr).await?;
    info!(%bind_addr, "GTFS Backend API listening");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(e) = signal::ctrl_c().await {
            error!("Ctrl+C handler error: {e}");
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match signal::unix::signal(signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(e) => {
                error!("SIGTERM handler error: {e}");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    info!("Shutdown signal received");
}