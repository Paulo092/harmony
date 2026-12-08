mod config;
mod invite;
mod rooms;
mod turn;
mod ws;

use std::sync::{Arc, Mutex};

use anyhow::Context;
use axum::Router;
use axum::routing::get;
use tracing_subscriber::EnvFilter;

use crate::config::Config;
use crate::rooms::Rooms;

#[derive(Clone)]
pub struct AppState {
    pub rooms: Arc<Mutex<Rooms>>,
    pub config: Arc<Config>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config = Config::from_env()?;
    let bind = config.bind;
    let state = AppState {
        rooms: Arc::default(),
        config: Arc::new(config),
    };

    let app = Router::new()
        .route("/ws", get(ws::handler))
        .route("/s/{room}", get(invite::page))
        .route("/healthz", get(|| async { "ok" }))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .with_context(|| format!("binding {bind}"))?;
    tracing::info!("signaling listening on {bind}");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
