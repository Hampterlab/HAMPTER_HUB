mod config;
mod device;
mod error;
mod http;
mod mcp;
mod mock_ports;
mod models;
mod mqtt;
mod projection;
mod routing;
mod state;
mod virtual_tools;

use crate::{config::Config, mcp::HampterMcp, state::AppState};
use anyhow::Context;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "hampter_core_rs=info,rmcp=warn,tower_http=warn".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    let config = Config::from_env_and_args();
    let state = Arc::new(AppState::new(config.clone()).await);
    mqtt::start_mqtt_listener(state.clone()).await?;

    let cancellation = CancellationToken::new();
    let mcp_state = state.clone();
    let mcp_service = StreamableHttpService::new(
        move || Ok(HampterMcp::new(mcp_state.clone())),
        LocalSessionManager::default().into(),
        StreamableHttpServerConfig::default()
            .with_stateful_mode(false)
            .with_json_response(true)
            .disable_allowed_hosts()
            .with_cancellation_token(cancellation.child_token()),
    );

    let app = http::router(state.clone()).nest_service("/mcp", mcp_service);
    let listener = tokio::net::TcpListener::bind(config.bind_addr())
        .await
        .with_context(|| format!("bind {}", config.bind_addr()))?;

    tracing::info!(
        bind = %config.bind_addr(),
        data_dir = %config.data_dir.display(),
        static_dir = %config.static_dir.display(),
        mqtt = config.mqtt_enabled,
        "starting HAMPTER Rust core"
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
