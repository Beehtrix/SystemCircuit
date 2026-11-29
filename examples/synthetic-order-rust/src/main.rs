//! Binary entrypoint for the synthetic Rust Axum Order API reference application.

#![forbid(unsafe_code)]

use std::net::SocketAddr;

use synthetic_order_rust::{build_router, OrderServiceConfig, OtlpJsonSpanLayer};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    let otlp_file = std::env::var("SYNTHETIC_OTLP_FILE")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let otlp_layer = otlp_file
        .as_ref()
        .map(|path| OtlpJsonSpanLayer::new("synthetic-order").with_output_file(path));

    let fmt_layer = tracing_subscriber::fmt::layer()
        .json()
        .with_writer(std::io::stderr);
    let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    tracing_subscriber::registry()
        .with(env_filter)
        .with(fmt_layer)
        .with(otlp_layer.clone())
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
        otlp_file = otlp_file.as_deref().unwrap_or(""),
        "synthetic-order-rust listening"
    );

    axum::serve(listener, app)
        .await
        .expect("synthetic-order-rust server exited with error");

    if let (Some(path), Some(layer)) = (otlp_file, otlp_layer) {
        if let Err(err) = layer.write_to_file(&path) {
            eprintln!("failed to write OTLP trace file to {path}: {err}");
        }
    }
}
