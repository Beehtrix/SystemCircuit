//! Binary entrypoint for the synthetic Rust Axum Order API reference application.

#![forbid(unsafe_code)]

use std::net::SocketAddr;

use synthetic_order_rust::{build_router, OrderServiceConfig};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .json()
        .with_writer(std::io::stderr)
        .init();

    let config = OrderServiceConfig::from_env();
    let bind_addr: SocketAddr = std::env::var("SYNTHETIC_BIND_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:8081".to_owned())
        .parse()
        .expect("SYNTHETIC_BIND_ADDR must be a valid SocketAddr");

    let app = build_router(config.clone());
    let listener = tokio::net::TcpListener::bind(bind_addr)
        .await
        .expect("failed to bind TCP listener");

    tracing::info!(
        bind_addr = %bind_addr,
        broken_parity = config.broken_parity,
        inventory_delay_ms = config.inventory_delay_ms,
        payment_delay_ms = config.payment_delay_ms,
        "synthetic-order-rust listening"
    );

    axum::serve(listener, app)
        .await
        .expect("synthetic-order-rust server exited with error");
}
