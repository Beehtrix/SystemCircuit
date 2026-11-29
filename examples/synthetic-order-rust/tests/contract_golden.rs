//! Golden contract integration tests for `synthetic-order-rust`.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::time::Instant;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde::Deserialize;
use serde_json::Value;
use synthetic_order_rust::{
    build_router, ErrorResponse, HealthResponse, OrderItem, OrderResponse, OrderServiceConfig,
    CANONICAL_OPERATION_ATTR,
};
use tower::ServiceExt;

#[derive(Debug, Deserialize)]
struct ContractFixture {
    health_check: HealthCheckSpec,
    vectors: Vec<GoldenVector>,
    broken_parity_expectation: BrokenParityExpectation,
}

#[derive(Debug, Deserialize)]
struct HealthCheckSpec {
    path: String,
    expected_status: u16,
    expected_fields: ExpectedHealthFields,
    allowed_languages: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ExpectedHealthFields {
    status: String,
    service: String,
}

#[derive(Debug, Deserialize)]
struct GoldenVector {
    id: String,
    method: String,
    path: String,
    request_body: Option<Value>,
    expected_status: u16,
    expected_order: Option<ExpectedOrder>,
    expected_error_contains: Option<String>,
    expected_error_exact: Option<String>,
    #[serde(default)]
    verify_get_after_create: bool,
}

#[derive(Debug, Deserialize)]
struct ExpectedOrder {
    customer_tier: String,
    items: Vec<OrderItem>,
    subtotal_cents: i64,
    discount_cents: i64,
    total_cents: i64,
    status: String,
    inventory_reserved: bool,
    payment_authorized: bool,
}

#[derive(Debug, Deserialize)]
struct BrokenParityExpectation {
    expected_failing_vector_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct OperationMappingFixture {
    attribute_key: String,
    mappings: Vec<OperationMappingEntry>,
}

#[derive(Debug, Deserialize)]
struct OperationMappingEntry {
    operation_id: String,
    cardinality: String,
    csharp_spans: Vec<String>,
    rust_spans: Vec<String>,
}

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
        .join("migration")
}

fn load_contract_fixture() -> ContractFixture {
    let path = fixtures_dir().join("order-api-contract.v1.json");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|err| panic!("failed to parse {}: {err}", path.display()))
}

async fn send_request(
    app: &axum::Router,
    method: Method,
    path: &str,
    body: Option<&Value>,
) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(path);
    let req_body = if let Some(json) = body {
        builder = builder.header("content-type", "application/json");
        Body::from(serde_json::to_vec(json).expect("serialize request body"))
    } else {
        Body::empty()
    };

    let response = app
        .clone()
        .oneshot(builder.body(req_body).expect("build request"))
        .await
        .expect("router oneshot");
    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes()
        .to_vec();
    (status, bytes)
}

fn verify_order_fields(
    vector_id: &str,
    actual: &OrderResponse,
    expected: &ExpectedOrder,
) -> Result<(), String> {
    if !actual.order_id.starts_with("ord-") {
        return Err(format!(
            "{vector_id}: unexpected order_id format '{}'",
            actual.order_id
        ));
    }
    if actual.customer_tier != expected.customer_tier {
        return Err(format!(
            "{vector_id}: customer_tier mismatch: expected {}, got {}",
            expected.customer_tier, actual.customer_tier
        ));
    }
    if actual.items != expected.items {
        return Err(format!("{vector_id}: items mismatch"));
    }
    if actual.subtotal_cents != expected.subtotal_cents {
        return Err(format!(
            "{vector_id}: subtotal_cents mismatch: expected {}, got {}",
            expected.subtotal_cents, actual.subtotal_cents
        ));
    }
    if actual.discount_cents != expected.discount_cents {
        return Err(format!(
            "{vector_id}: discount_cents mismatch: expected {}, got {}",
            expected.discount_cents, actual.discount_cents
        ));
    }
    if actual.total_cents != expected.total_cents {
        return Err(format!(
            "{vector_id}: total_cents mismatch: expected {}, got {}",
            expected.total_cents, actual.total_cents
        ));
    }
    if actual.status != expected.status {
        return Err(format!(
            "{vector_id}: status mismatch: expected {}, got {}",
            expected.status, actual.status
        ));
    }
    if actual.inventory_reserved != expected.inventory_reserved {
        return Err(format!("{vector_id}: inventory_reserved mismatch"));
    }
    if actual.payment_authorized != expected.payment_authorized {
        return Err(format!("{vector_id}: payment_authorized mismatch"));
    }
    Ok(())
}

async fn evaluate_vector(app: &axum::Router, vector: &GoldenVector) -> Result<(), String> {
    let method: Method = vector
        .method
        .parse()
        .map_err(|err| format!("{}: invalid method: {err}", vector.id))?;
    let (status, bytes) =
        send_request(app, method, &vector.path, vector.request_body.as_ref()).await;

    if status.as_u16() != vector.expected_status {
        return Err(format!(
            "{}: expected status {}, got {} (body: {})",
            vector.id,
            vector.expected_status,
            status.as_u16(),
            String::from_utf8_lossy(&bytes)
        ));
    }

    if let Some(expected) = &vector.expected_order {
        let actual: OrderResponse = serde_json::from_slice(&bytes)
            .map_err(|err| format!("{}: invalid order json: {err}", vector.id))?;
        verify_order_fields(&vector.id, &actual, expected)?;

        if vector.verify_get_after_create {
            let get_path = format!("/orders/{}", actual.order_id);
            let (get_status, get_bytes) = send_request(app, Method::GET, &get_path, None).await;
            if get_status != StatusCode::OK {
                return Err(format!(
                    "{}: GET {get_path} returned {get_status}",
                    vector.id
                ));
            }
            let fetched: OrderResponse = serde_json::from_slice(&get_bytes)
                .map_err(|err| format!("{}: invalid GET order json: {err}", vector.id))?;
            if fetched != actual {
                return Err(format!("{}: GET order did not match POST order", vector.id));
            }
        }
    }

    if let Some(expected_sub) = &vector.expected_error_contains {
        let err_body: ErrorResponse = serde_json::from_slice(&bytes)
            .map_err(|err| format!("{}: invalid error json: {err}", vector.id))?;
        if !err_body
            .error
            .to_ascii_lowercase()
            .contains(&expected_sub.to_ascii_lowercase())
        {
            return Err(format!(
                "{}: expected error containing '{}', got '{}'",
                vector.id, expected_sub, err_body.error
            ));
        }
    }

    if let Some(expected_exact) = &vector.expected_error_exact {
        let err_body: ErrorResponse = serde_json::from_slice(&bytes)
            .map_err(|err| format!("{}: invalid error json: {err}", vector.id))?;
        if err_body.error != *expected_exact {
            return Err(format!(
                "{}: expected exact error '{}', got '{}'",
                vector.id, expected_exact, err_body.error
            ));
        }
    }

    Ok(())
}

#[tokio::test]
async fn health_endpoint_matches_contract() {
    let fixture = load_contract_fixture();
    let app = build_router(OrderServiceConfig::default());

    let (status, bytes) = send_request(&app, Method::GET, &fixture.health_check.path, None).await;
    assert_eq!(status.as_u16(), fixture.health_check.expected_status);

    let health: HealthResponse = serde_json::from_slice(&bytes).expect("parse health response");
    assert_eq!(health.status, fixture.health_check.expected_fields.status);
    assert_eq!(health.service, fixture.health_check.expected_fields.service);
    assert_eq!(health.language, "rust");
    assert!(fixture
        .health_check
        .allowed_languages
        .contains(&health.language));
}

#[tokio::test]
async fn golden_vectors_pass_in_normal_mode() {
    let fixture = load_contract_fixture();
    let app = build_router(OrderServiceConfig::default());

    for vector in &fixture.vectors {
        if let Err(err) = evaluate_vector(&app, vector).await {
            panic!("golden vector failed in normal mode: {err}");
        }
    }
}

#[tokio::test]
async fn broken_parity_mode_fails_expected_golden_vectors() {
    let fixture = load_contract_fixture();
    let app = build_router(OrderServiceConfig {
        broken_parity: true,
        ..OrderServiceConfig::default()
    });

    let mut failing_ids = Vec::new();
    for vector in &fixture.vectors {
        if evaluate_vector(&app, vector).await.is_err() {
            failing_ids.push(vector.id.clone());
        }
    }

    assert_eq!(
        failing_ids,
        fixture
            .broken_parity_expectation
            .expected_failing_vector_ids,
        "broken-parity mode must fail exactly the expected gold-tier vectors"
    );
}

#[tokio::test]
async fn parallel_inventory_and_payment_execute_concurrently() {
    let app = build_router(OrderServiceConfig {
        broken_parity: false,
        inventory_delay_ms: 120,
        payment_delay_ms: 120,
    });

    let body = serde_json::json!({
        "customer_tier": "standard",
        "items": [
            { "sku": "WIDGET-001", "quantity": 1, "unit_price_cents": 1000 }
        ]
    });

    let start = Instant::now();
    let (status, _) = send_request(&app, Method::POST, "/orders", Some(&body)).await;
    let elapsed = start.elapsed();

    assert_eq!(status, StatusCode::CREATED);
    assert!(
        elapsed.as_millis() >= 100 && elapsed.as_millis() < 230,
        "expected parallel execution around ~120ms (not ~240ms sequential), got {}ms",
        elapsed.as_millis()
    );
}

#[test]
fn operation_mapping_fixture_is_valid() {
    let path = fixtures_dir().join("operation-mapping.v1.json");
    let raw = std::fs::read_to_string(&path).expect("read operation mapping fixture");
    let mapping: OperationMappingFixture =
        serde_json::from_str(&raw).expect("parse operation mapping fixture");

    assert_eq!(mapping.attribute_key, CANONICAL_OPERATION_ATTR);

    let required = [
        "order.create",
        "order.validate",
        "order.inventory",
        "order.payment",
        "order.persist",
    ];
    for op in required {
        assert!(
            mapping.mappings.iter().any(|m| m.operation_id == op),
            "missing required operation mapping: {op}"
        );
    }

    assert!(
        mapping.mappings.iter().any(|m| m.cardinality == "1:1"),
        "expected at least one 1:1 mapping"
    );
    assert!(
        mapping
            .mappings
            .iter()
            .any(|m| m.cardinality == "1:N" && m.rust_spans.len() > 1),
        "expected at least one 1:N mapping"
    );
    for entry in &mapping.mappings {
        assert_ne!(entry.csharp_spans.len(), 0);
        assert_ne!(entry.rust_spans.len(), 0);
    }
}
