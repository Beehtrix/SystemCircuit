//! Synthetic Rust Axum Order API reference application for C# to Rust migration dogfood.

#![forbid(unsafe_code)]

pub mod otlp;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
pub use otlp::{
    OtlpAnyValue, OtlpExportTraceServiceRequest, OtlpInstrumentationScope, OtlpJsonSpanLayer,
    OtlpKeyValue, OtlpResource, OtlpResourceSpans, OtlpScopeSpans, OtlpSpan, OtlpStatus,
};
use serde::{Deserialize, Serialize};
use tracing::Instrument;

/// Canonical attribute key re-exported from `systemcircuit-sdk` for parity checks.
pub const CANONICAL_OPERATION_ATTR: &str = systemcircuit_sdk::ATTR_OPERATION_ID;

/// Canonical scenario attribute key re-exported from `systemcircuit-sdk`.
pub const CANONICAL_SCENARIO_ATTR: &str = systemcircuit_sdk::ATTR_SCENARIO_ID;

/// Header name to attach a canonical `systemcircuit.scenario.id` tag to a request span.
pub const HEADER_SCENARIO_ID: &str = "x-systemcircuit-scenario-id";

/// Maximum simulated dependency delay accepted via config or headers (5 seconds).
pub const MAX_SIMULATED_DELAY_MS: u64 = 5_000;

/// Maximum payment total authorized by the synthetic payment service (1,000,000 cents).
pub const MAX_PAYMENT_CENTS: i64 = 1_000_000;

/// SKU sentinel that triggers an inventory conflict (`409 Conflict`).
pub const OUT_OF_STOCK_SKU: &str = "OUT_OF_STOCK";

/// Header name to override simulated inventory delay for a single request.
pub const HEADER_INVENTORY_DELAY_MS: &str = "x-simulated-inventory-delay-ms";

/// Header name to override simulated payment delay for a single request.
pub const HEADER_PAYMENT_DELAY_MS: &str = "x-simulated-payment-delay-ms";

/// Runtime configuration for the synthetic Order API.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OrderServiceConfig {
    /// When `true`, intentionally miscalculates `gold` tier discount as 5% instead of 10%.
    pub broken_parity: bool,
    /// Simulated inventory dependency latency in milliseconds.
    pub inventory_delay_ms: u64,
    /// Simulated payment dependency latency in milliseconds.
    pub payment_delay_ms: u64,
    /// When `true`, awaits `check_inventory` and `authorize_payment` sequentially (naive baseline);
    /// when `false` (default), awaits them concurrently via `tokio::join!` (optimized candidate).
    pub sequential_checks: bool,
}

impl OrderServiceConfig {
    /// Loads configuration from `SYNTHETIC_*` environment variables.
    pub fn from_env() -> Self {
        let broken_parity = std::env::var("SYNTHETIC_BROKEN_PARITY")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let inventory_delay_ms =
            parse_env_u64("SYNTHETIC_INVENTORY_DELAY_MS").min(MAX_SIMULATED_DELAY_MS);
        let payment_delay_ms =
            parse_env_u64("SYNTHETIC_PAYMENT_DELAY_MS").min(MAX_SIMULATED_DELAY_MS);
        let sequential_checks = std::env::var("SYNTHETIC_SEQUENTIAL_CHECKS")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

        Self {
            broken_parity,
            inventory_delay_ms,
            payment_delay_ms,
            sequential_checks,
        }
    }
}

fn parse_env_u64(name: &str) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0)
}

fn parse_header_delay(headers: &HeaderMap, name: &str, fallback_ms: u64) -> u64 {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(fallback_ms)
        .min(MAX_SIMULATED_DELAY_MS)
}

/// Shared application state.
#[derive(Debug, Clone)]
pub struct AppState {
    config: OrderServiceConfig,
    store: Arc<Mutex<OrderStoreInner>>,
}

#[derive(Debug)]
struct OrderStoreInner {
    next_id: u64,
    orders: BTreeMap<String, OrderResponse>,
}

impl Default for OrderStoreInner {
    fn default() -> Self {
        Self {
            next_id: 1,
            orders: BTreeMap::new(),
        }
    }
}

impl AppState {
    /// Creates a new application state with an empty deterministic in-memory store.
    pub fn new(config: OrderServiceConfig) -> Self {
        Self {
            config,
            store: Arc::new(Mutex::new(OrderStoreInner::default())),
        }
    }
}

/// Line item in an order request and response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderItem {
    /// Product SKU identifier.
    pub sku: String,
    /// Ordered quantity (must be > 0).
    pub quantity: i64,
    /// Unit price in integer cents (must be > 0).
    pub unit_price_cents: i64,
}

/// Request payload for `POST /orders`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateOrderRequest {
    /// Customer discount tier: `"standard"`, `"gold"`, or `"vip"`.
    pub customer_tier: String,
    /// Non-empty list of order items.
    pub items: Vec<OrderItem>,
}

/// Canonical response payload for `POST /orders` (`201`) and `GET /orders/{id}` (`200`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderResponse {
    /// Deterministic sequential order identifier (e.g. `ord-000001`).
    pub order_id: String,
    /// Customer discount tier.
    pub customer_tier: String,
    /// Ordered items.
    pub items: Vec<OrderItem>,
    /// Sum of `quantity * unit_price_cents` across all items.
    pub subtotal_cents: i64,
    /// Integer-floor discount in cents.
    pub discount_cents: i64,
    /// Final total (`subtotal_cents - discount_cents`).
    pub total_cents: i64,
    /// Order lifecycle status (`"confirmed"`).
    pub status: String,
    /// Whether inventory was reserved.
    pub inventory_reserved: bool,
    /// Whether payment was authorized.
    pub payment_authorized: bool,
}

/// Health response payload for `GET /health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    /// Service health status (`"ok"`).
    pub status: String,
    /// Canonical service name (`"synthetic-order"`).
    pub service: String,
    /// Implementation language (`"rust"`).
    pub language: String,
}

/// Error response payload for `4xx` responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorResponse {
    /// Human-readable error message.
    pub error: String,
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(ErrorResponse {
                error: self.message,
            }),
        )
            .into_response()
    }
}

/// Builds the Axum router for the synthetic Order API.
pub fn build_router(config: OrderServiceConfig) -> Router {
    let state = AppState::new(config);
    Router::new()
        .route("/health", get(health_handler))
        .route("/orders", post(create_order_handler))
        .route("/orders/{id}", get(get_order_handler))
        .with_state(state)
}

async fn health_handler() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".to_owned(),
        service: "synthetic-order".to_owned(),
        language: "rust".to_owned(),
    })
}

#[derive(Debug, Clone, Copy)]
struct PricingSummary {
    subtotal: i64,
    discount: i64,
    total: i64,
}

async fn create_order_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<CreateOrderRequest>,
) -> Result<(StatusCode, Json<OrderResponse>), ApiError> {
    let scenario_id = headers
        .get(HEADER_SCENARIO_ID)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty());

    let span = tracing::info_span!(
        "order.create",
        otel.kind = "server",
        systemcircuit.operation.id = "order.create",
        systemcircuit.scenario.id = tracing::field::Empty,
        http.request.method = "POST",
        http.response.status_code = tracing::field::Empty,
        otel.status_code = tracing::field::Empty,
        otel.status_message = tracing::field::Empty,
        order.item_count = payload.items.len()
    );
    if let Some(scenario) = scenario_id {
        span.record(CANONICAL_SCENARIO_ATTR, scenario);
    }

    async move {
        let outcome: Result<(StatusCode, Json<OrderResponse>), ApiError> = async {
            let pricing = validate_and_price(&payload, state.config.broken_parity)?;

            let inventory_delay_ms = parse_header_delay(
                &headers,
                HEADER_INVENTORY_DELAY_MS,
                state.config.inventory_delay_ms,
            );
            let payment_delay_ms = parse_header_delay(
                &headers,
                HEADER_PAYMENT_DELAY_MS,
                state.config.payment_delay_ms,
            );

            let (inventory_result, payment_result) = if state.config.sequential_checks {
                let inv = check_inventory(&payload.items, inventory_delay_ms).await;
                let pay = authorize_payment(pricing.total, payment_delay_ms).await;
                (inv, pay)
            } else {
                tokio::join!(
                    check_inventory(&payload.items, inventory_delay_ms),
                    authorize_payment(pricing.total, payment_delay_ms),
                )
            };

            inventory_result?;
            payment_result?;

            let order = persist_order(&state.store, payload, pricing)?;
            Ok((StatusCode::CREATED, Json(order)))
        }
        .await;

        let current = tracing::Span::current();
        match &outcome {
            Ok((status, _)) => {
                current.record("http.response.status_code", i64::from(status.as_u16()));
                current.record("otel.status_code", "OK");
            }
            Err(err) => {
                current.record("http.response.status_code", i64::from(err.status.as_u16()));
                current.record("otel.status_code", "ERROR");
                current.record("otel.status_message", err.message.as_str());
            }
        }
        outcome
    }
    .instrument(span)
    .await
}

fn validate_and_price(
    payload: &CreateOrderRequest,
    broken_parity: bool,
) -> Result<PricingSummary, ApiError> {
    let _span = tracing::info_span!(
        "order.validate",
        systemcircuit.operation.id = "order.validate",
        order.item_count = payload.items.len()
    )
    .entered();

    let discount_rate: i64 = match payload.customer_tier.as_str() {
        "standard" => 0,
        "gold" => {
            if broken_parity {
                5
            } else {
                10
            }
        }
        "vip" => 20,
        _ => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid customer_tier: must be standard, gold, or vip",
            ));
        }
    };

    if payload.items.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "items must not be empty",
        ));
    }

    let mut subtotal_cents: i64 = 0;
    for item in &payload.items {
        if item.sku.trim().is_empty() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "item sku must not be empty",
            ));
        }
        if item.quantity <= 0 {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "item quantity must be greater than zero",
            ));
        }
        if item.unit_price_cents <= 0 {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "item unit_price_cents must be greater than zero",
            ));
        }
        let line_total = item
            .quantity
            .checked_mul(item.unit_price_cents)
            .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "order line total overflow"))?;
        subtotal_cents = subtotal_cents
            .checked_add(line_total)
            .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "order subtotal overflow"))?;
    }

    let discount_cents = subtotal_cents
        .checked_mul(discount_rate)
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "order discount overflow"))?
        / 100;
    let total_cents = subtotal_cents - discount_cents;

    Ok(PricingSummary {
        subtotal: subtotal_cents,
        discount: discount_cents,
        total: total_cents,
    })
}

async fn check_inventory(items: &[OrderItem], delay_ms: u64) -> Result<(), ApiError> {
    let span = tracing::info_span!(
        "inventory.check",
        systemcircuit.operation.id = "order.inventory",
        order.item_count = items.len()
    );

    async move {
        if delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }
        if items.iter().any(|item| item.sku == OUT_OF_STOCK_SKU) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "inventory unavailable for requested item",
            ));
        }
        Ok(())
    }
    .instrument(span)
    .await
}

async fn authorize_payment(total_cents: i64, delay_ms: u64) -> Result<(), ApiError> {
    let span = tracing::info_span!(
        "payment.authorize",
        systemcircuit.operation.id = "order.payment"
    );

    async move {
        if delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }
        check_payment_limit(total_cents)
    }
    .instrument(span)
    .await
}

fn check_payment_limit(total_cents: i64) -> Result<(), ApiError> {
    let _span = tracing::info_span!(
        "payment.limit_check",
        systemcircuit.operation.id = "order.payment"
    )
    .entered();

    if total_cents > MAX_PAYMENT_CENTS {
        return Err(ApiError::new(
            StatusCode::PAYMENT_REQUIRED,
            "payment authorization declined: order total exceeds limit",
        ));
    }
    Ok(())
}

fn persist_order(
    store: &Arc<Mutex<OrderStoreInner>>,
    payload: CreateOrderRequest,
    pricing: PricingSummary,
) -> Result<OrderResponse, ApiError> {
    let _span = tracing::info_span!(
        "order.persist",
        systemcircuit.operation.id = "order.persist"
    )
    .entered();

    let mut guard = store
        .lock()
        .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "order store unavailable"))?;
    let order_id = format!("ord-{:06}", guard.next_id);
    guard.next_id += 1;

    let order = OrderResponse {
        order_id: order_id.clone(),
        customer_tier: payload.customer_tier,
        items: payload.items,
        subtotal_cents: pricing.subtotal,
        discount_cents: pricing.discount,
        total_cents: pricing.total,
        status: "confirmed".to_owned(),
        inventory_reserved: true,
        payment_authorized: true,
    };

    guard.orders.insert(order_id, order.clone());
    Ok(order)
}

async fn get_order_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(order_id): Path<String>,
) -> Result<Json<OrderResponse>, ApiError> {
    let scenario_id = headers
        .get(HEADER_SCENARIO_ID)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty());

    let span = tracing::info_span!(
        "order.get",
        otel.kind = "server",
        systemcircuit.operation.id = "order.get",
        systemcircuit.scenario.id = tracing::field::Empty,
        http.request.method = "GET",
        http.response.status_code = tracing::field::Empty,
        otel.status_code = tracing::field::Empty,
        otel.status_message = tracing::field::Empty
    );
    if let Some(scenario) = scenario_id {
        span.record(CANONICAL_SCENARIO_ATTR, scenario);
    }

    async move {
        let outcome = {
            let guard = state.store.lock().map_err(|_| {
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "order store unavailable")
            });
            match guard {
                Ok(guard) => guard
                    .orders
                    .get(&order_id)
                    .cloned()
                    .map(Json)
                    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "order not found")),
                Err(err) => Err(err),
            }
        };

        let current = tracing::Span::current();
        match &outcome {
            Ok(_) => {
                current.record("http.response.status_code", 200_i64);
                current.record("otel.status_code", "OK");
            }
            Err(err) => {
                current.record("http.response.status_code", i64::from(err.status.as_u16()));
                current.record("otel.status_code", "ERROR");
                current.record("otel.status_message", err.message.as_str());
            }
        }
        outcome
    }
    .instrument(span)
    .await
}
