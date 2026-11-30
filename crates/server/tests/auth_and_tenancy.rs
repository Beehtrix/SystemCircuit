//! Integration tests for Phase 1: hashed Bearer API key auth, constant-time comparison,
//! per-tenant token-bucket rate limiting, multi-tenant storage/job partitioning, and
//! fail-closed server configuration.

#![forbid(unsafe_code)]

use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, RETRY_AFTER, WWW_AUTHENTICATE};
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use systemcircuit_contracts::ContractError;
use systemcircuit_server::{
    build_router_with_options, constant_time_eq, validate_server_config, ApiErrorBody, AuthMode,
    EvidenceResponse, GraphDetailResponse, HashedBearerApiKeyAuth, HealthResponse,
    ImportAcceptedResponse, ImportJob, ImportJobStatus, ListRunsResponse, RateLimitConfig,
    ServerConfig, TenantAuthProvider, TenantContext, TokenBucketRateLimiter,
    HEADER_IDEMPOTENCY_KEY, HEADER_RUN_ID,
};
use systemcircuit_store::{LocalRunStore, RunManifest};
use tower::ServiceExt;

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempTestDir {
    path: PathBuf,
}

impl TempTestDir {
    fn new(label: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "systemcircuit-auth-test-{}-{}-{seq}",
            label,
            std::process::id()
        ));
        if dir.exists() {
            let _ = fs::remove_dir_all(&dir);
        }
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self { path: dir }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

async fn read_json<T: serde::de::DeserializeOwned>(response: axum::response::Response) -> T {
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("collect response body")
        .to_bytes();
    serde_json::from_slice(&bytes).expect("deserialize JSON response body")
}

fn sample_otlp_json_payload(trace_id: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "resourceSpans": [{
            "resource": {
                "attributes": [{
                    "key": "service.name",
                    "value": { "stringValue": "checkout-svc" }
                }]
            },
            "scopeSpans": [{
                "spans": [{
                    "traceId": trace_id,
                    "spanId": "1111111111111111",
                    "name": "POST /checkout",
                    "kind": 2,
                    "startTimeUnixNano": "1700000000000000000",
                    "endTimeUnixNano": "1700000000050000000",
                    "status": { "code": 1 }
                }]
            }]
        }]
    }))
    .expect("serialize sample OTLP JSON")
}

fn build_two_tenant_auth() -> (Arc<HashedBearerApiKeyAuth>, &'static str, &'static str) {
    let token_a = "sc-secret-tenant-alpha-token-001";
    let token_b = "sc-secret-tenant-beta-token-002";

    let mut auth = HashedBearerApiKeyAuth::new();
    auth.insert_hash(
        &HashedBearerApiKeyAuth::hash_api_key(token_a),
        TenantContext {
            tenant_id: "tenant-alpha".to_owned(),
            subject: "svc-alpha".to_owned(),
            scopes: vec!["runs:read".to_owned(), "runs:write".to_owned()],
        },
    )
    .expect("insert tenant-alpha hash");
    auth.insert_hash(
        &HashedBearerApiKeyAuth::hash_api_key(token_b),
        TenantContext {
            tenant_id: "tenant-beta".to_owned(),
            subject: "svc-beta".to_owned(),
            scopes: vec!["runs:read".to_owned(), "runs:write".to_owned()],
        },
    )
    .expect("insert tenant-beta hash");

    (Arc::new(auth), token_a, token_b)
}

#[test]
fn constant_time_eq_and_hashed_api_key_file_validation() {
    assert!(constant_time_eq(b"", b""));
    assert!(constant_time_eq(b"abcdef0123456789", b"abcdef0123456789"));
    assert!(!constant_time_eq(b"abcdef0123456789", b"xbcdef0123456789"));
    assert!(!constant_time_eq(b"abcdef0123456789", b"abcdef0123456780"));
    assert!(!constant_time_eq(b"short", b"longer"));

    let tmp = TempTestDir::new("keys-file");
    let token_a = "plaintext-secret-a";
    let hash_a_upper = HashedBearerApiKeyAuth::hash_api_key(token_a).to_ascii_uppercase();

    // 1. JSON map format (with uppercase hex normalization).
    let map_file = tmp.path().join("keys-map.json");
    fs::write(
        &map_file,
        serde_json::to_vec(&serde_json::json!({
            hash_a_upper: {
                "tenant_id": "acme-prod",
                "subject": "ci-bot",
                "scopes": ["runs:read", "runs:write"]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let auth_map = HashedBearerApiKeyAuth::from_json_file(&map_file).expect("load JSON map");
    assert_eq!(auth_map.len(), 1);
    let ctx = auth_map
        .authenticate(Some(&format!("Bearer {token_a}")))
        .expect("authenticate valid token");
    assert_eq!(ctx.tenant_id, "acme-prod");
    assert_eq!(ctx.subject, "ci-bot");

    // 2. JSON `{ "keys": [...] }` format.
    let list_file = tmp.path().join("keys-list.json");
    let token_b = "plaintext-secret-b";
    let hash_b = HashedBearerApiKeyAuth::hash_api_key(token_b);
    fs::write(
        &list_file,
        serde_json::to_vec(&serde_json::json!({
            "keys": [{
                "sha256": hash_b,
                "tenant_id": "globex",
                "subject": "ingestor",
                "scopes": ["runs:write"]
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let auth_list = HashedBearerApiKeyAuth::from_json_file(&list_file).expect("load keys list");
    assert_eq!(auth_list.len(), 1);
    let ctx_b = auth_list
        .authenticate(Some(&format!("Bearer {token_b}")))
        .expect("authenticate list token");
    assert_eq!(ctx_b.tenant_id, "globex");

    // 3. Rejects plaintext (non-64-hex) key and never echoes the secret in error message!
    let bad_key_file = tmp.path().join("bad-plaintext-key.json");
    let leaked_secret = "sk_live_super_secret_plaintext_token";
    fs::write(
        &bad_key_file,
        serde_json::to_vec(&serde_json::json!({
            leaked_secret: {
                "tenant_id": "acme",
                "subject": "user",
                "scopes": []
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let err = HashedBearerApiKeyAuth::from_json_file(&bad_key_file)
        .expect_err("must reject plaintext key");
    assert!(matches!(err, ContractError::Validation(_)));
    assert!(
        !err.to_string().contains(leaked_secret),
        "error message must never echo plaintext key: {err}"
    );

    // 4. Rejects path-traversal tenant_id.
    let bad_tenant_file = tmp.path().join("bad-tenant.json");
    fs::write(
        &bad_tenant_file,
        serde_json::to_vec(&serde_json::json!({
            hash_b: {
                "tenant_id": "../escape",
                "subject": "attacker",
                "scopes": []
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let err = HashedBearerApiKeyAuth::from_json_file(&bad_tenant_file)
        .expect_err("must reject traversal tenant_id");
    assert!(matches!(err, ContractError::Validation(_)));
}

#[test]
fn validate_server_config_enforces_fail_closed_auth_and_bind_policies() {
    let wildcard = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 8090);

    // 1. Default loopback + AuthMode::None -> OK.
    assert!(validate_server_config(&ServerConfig::default()).is_ok());

    // 2. Non-loopback without allow_non_loopback -> PermissionDenied.
    let cfg_no_optin = ServerConfig {
        bind_addr: wildcard,
        allow_non_loopback: false,
        ..ServerConfig::default()
    };
    assert!(matches!(
        validate_server_config(&cfg_no_optin),
        Err(ContractError::PermissionDenied(_))
    ));

    // 3. Non-loopback + allow_non_loopback + AuthMode::None + !insecure_no_auth -> PermissionDenied!
    let cfg_fail_closed = ServerConfig {
        bind_addr: wildcard,
        allow_non_loopback: true,
        auth_mode: AuthMode::None,
        insecure_no_auth: false,
        ..ServerConfig::default()
    };
    let err = validate_server_config(&cfg_fail_closed)
        .expect_err("non-loopback with --auth none must fail closed");
    assert!(matches!(err, ContractError::PermissionDenied(_)));
    assert!(err.to_string().contains("--insecure-no-auth"));

    // 4. Non-loopback + allow_non_loopback + AuthMode::None + insecure_no_auth -> OK (with warning).
    let cfg_insecure_optin = ServerConfig {
        bind_addr: wildcard,
        allow_non_loopback: true,
        auth_mode: AuthMode::None,
        insecure_no_auth: true,
        ..ServerConfig::default()
    };
    assert!(validate_server_config(&cfg_insecure_optin).is_ok());

    // 5. Non-loopback + allow_non_loopback + AuthMode::Bearer + api_keys_file -> OK.
    let cfg_bearer = ServerConfig {
        bind_addr: wildcard,
        allow_non_loopback: true,
        auth_mode: AuthMode::Bearer,
        api_keys_file: Some(PathBuf::from("keys.json")),
        ..ServerConfig::default()
    };
    assert!(validate_server_config(&cfg_bearer).is_ok());

    // 6. AuthMode::Bearer without api_keys_file -> Validation error.
    let cfg_bearer_no_file = ServerConfig {
        auth_mode: AuthMode::Bearer,
        api_keys_file: None,
        ..ServerConfig::default()
    };
    assert!(matches!(
        validate_server_config(&cfg_bearer_no_file),
        Err(ContractError::Validation(_))
    ));

    // 7. AuthMode::Oidc without OidcConfig -> Validation error; with valid OidcConfig -> feature-gated.
    let cfg_oidc_missing = ServerConfig {
        auth_mode: AuthMode::Oidc,
        ..ServerConfig::default()
    };
    assert!(matches!(
        validate_server_config(&cfg_oidc_missing),
        Err(ContractError::Validation(_))
    ));

    let cfg_oidc_valid = ServerConfig {
        auth_mode: AuthMode::Oidc,
        oidc: Some(systemcircuit_server::OidcConfig::new(
            "https://issuer.example.com",
            "systemcircuit-api",
        )),
        ..ServerConfig::default()
    };
    #[cfg(not(feature = "oidc"))]
    assert!(matches!(
        validate_server_config(&cfg_oidc_valid),
        Err(ContractError::Unsupported(_))
    ));
    #[cfg(feature = "oidc")]
    assert!(validate_server_config(&cfg_oidc_valid).is_ok());

    // 8. Zero rate limit -> Validation error.
    let cfg_zero_rl = ServerConfig {
        rate_limit: Some(RateLimitConfig { rps: 0, burst: 5 }),
        ..ServerConfig::default()
    };
    assert!(matches!(
        validate_server_config(&cfg_zero_rl),
        Err(ContractError::Validation(_))
    ));
}

#[tokio::test]
async fn bearer_auth_enforces_401_and_keeps_health_open() {
    let tmp = TempTestDir::new("auth-401");
    let store = LocalRunStore::create_or_open(tmp.path()).expect("open store");
    let (auth, token_a, _token_b) = build_two_tenant_auth();
    let app = build_router_with_options(store, auth, None);

    // 1. GET /v1/health stays open without credentials -> 200 OK.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let health: HealthResponse = read_json(resp).await;
    assert_eq!(health.status, "ok");

    // 2. Missing token -> 401 Unauthorized + WWW-Authenticate: Bearer.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/runs")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        resp.headers()
            .get(WWW_AUTHENTICATE)
            .and_then(|v| v.to_str().ok()),
        Some("Bearer")
    );
    let err_body: ApiErrorBody = read_json(resp).await;
    assert_eq!(err_body.code, "UNAUTHORIZED");

    // 3. Wrong token -> 401 Unauthorized.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/runs")
                .header(AUTHORIZATION, "Bearer completely-wrong-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let err_body: ApiErrorBody = read_json(resp).await;
    assert_eq!(err_body.code, "UNAUTHORIZED");

    // 4. Valid token -> 200 OK.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/runs")
                .header(AUTHORIZATION, format!("Bearer {token_a}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let runs: ListRunsResponse = read_json(resp).await;
    assert_eq!(runs.runs, Vec::<String>::new());
}

async fn get_with_bearer(app: &axum::Router, uri: &str, token: &str) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn cross_tenant_isolation_blocks_reads_manifests_graphs_and_evidence() {
    let tmp = TempTestDir::new("tenancy-reads");
    let store = LocalRunStore::create_or_open(tmp.path()).expect("open store");
    let (auth, token_a, token_b) = build_two_tenant_auth();
    let app = build_router_with_options(store, auth, None);

    let trace_a = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let payload_a = sample_otlp_json_payload(trace_a);

    // 1. Tenant A ingests run-alpha via POST /v1/traces.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/traces")
                .header(AUTHORIZATION, format!("Bearer {token_a}"))
                .header(CONTENT_TYPE, "application/json")
                .header(HEADER_RUN_ID, "run-alpha-01")
                .body(Body::from(payload_a))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Tenant A can list, read manifest, read graph detail, and read evidence.
    let resp = get_with_bearer(&app, "/v1/runs", token_a).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let runs_a: ListRunsResponse = read_json(resp).await;
    assert_eq!(runs_a.runs, vec!["run-alpha-01".to_owned()]);

    let resp = get_with_bearer(&app, "/v1/runs/run-alpha-01/manifest", token_a).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let manifest_a: RunManifest = read_json(resp).await;
    assert_eq!(manifest_a.run_id, "run-alpha-01");

    let graph_uri = format!("/v1/runs/run-alpha-01/graphs/{trace_a}");
    let resp = get_with_bearer(&app, &graph_uri, token_a).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let _graph_a: GraphDetailResponse = read_json(resp).await;

    let resp = get_with_bearer(&app, "/v1/evidence/run-alpha-01", token_a).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let evidence_a: EvidenceResponse = read_json(resp).await;
    assert!(evidence_a.integrity_verified);

    // 2. Tenant B CANNOT see Tenant A's run in list, manifest, graph, or evidence -> 404 Not Found!
    let resp = get_with_bearer(&app, "/v1/runs", token_b).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let runs_b: ListRunsResponse = read_json(resp).await;
    assert_eq!(
        runs_b.runs,
        Vec::<String>::new(),
        "Tenant B must not see Tenant A's runs"
    );

    for forbidden_uri in [
        "/v1/runs/run-alpha-01/manifest",
        graph_uri.as_str(),
        "/v1/evidence/run-alpha-01",
    ] {
        let resp = get_with_bearer(&app, forbidden_uri, token_b).await;
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "Tenant B must get 404 for {forbidden_uri}"
        );
    }
}

#[tokio::test]
async fn cross_tenant_isolation_blocks_jobs_and_scopes_idempotency_keys() {
    let tmp = TempTestDir::new("tenancy-jobs");
    let store = LocalRunStore::create_or_open(tmp.path()).expect("open store");
    let (auth, token_a, token_b) = build_two_tenant_auth();
    let app = build_router_with_options(store, auth, None);

    let payload_a = sample_otlp_json_payload("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/imports?format=otlp")
                .header(AUTHORIZATION, format!("Bearer {token_a}"))
                .header(HEADER_RUN_ID, "run-alpha-job")
                .header(HEADER_IDEMPOTENCY_KEY, "shared-idem-key")
                .body(Body::from(payload_a))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::ACCEPTED);
    let accepted_a: ImportAcceptedResponse = read_json(resp).await;

    // Wait briefly for job A to settle.
    let mut job_a_done = false;
    for _ in 0..40 {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/jobs/{}", accepted_a.job_id))
                    .header(AUTHORIZATION, format!("Bearer {token_a}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let job: ImportJob = read_json(resp).await;
        if job.status == ImportJobStatus::Succeeded {
            job_a_done = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(job_a_done, "Tenant A's import job must succeed");

    // Tenant B polling Tenant A's job_id -> 404 Not Found!
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/jobs/{}", accepted_a.job_id))
                .header(AUTHORIZATION, format!("Bearer {token_b}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // Tenant B posting with the SAME Idempotency-Key gets a brand new job (no cross-tenant leak).
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/imports?format=otlp")
                .header(AUTHORIZATION, format!("Bearer {token_b}"))
                .header(HEADER_RUN_ID, "run-beta-job")
                .header(HEADER_IDEMPOTENCY_KEY, "shared-idem-key")
                .body(Body::from(sample_otlp_json_payload(
                    "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::ACCEPTED);
    let accepted_b: ImportAcceptedResponse = read_json(resp).await;
    assert_ne!(accepted_a.job_id, accepted_b.job_id);
    assert_eq!(accepted_b.run_id, "run-beta-job");
}

#[tokio::test]
async fn rate_limiter_returns_429_with_retry_after_and_isolates_tenants() {
    let tmp = TempTestDir::new("rate-limit");
    let store = LocalRunStore::create_or_open(tmp.path()).expect("open store");
    let (auth, token_a, token_b) = build_two_tenant_auth();
    // Burst of 2 requests per tenant, refill 1 req/sec.
    let limiter = Arc::new(TokenBucketRateLimiter::new(2, 1));
    let app = build_router_with_options(store, auth, Some(limiter));

    // Tenant A uses its 2-token burst -> both 200 OK.
    for _ in 0..2 {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/runs")
                    .header(AUTHORIZATION, format!("Bearer {token_a}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    // Tenant A's 3rd immediate request -> 429 Too Many Requests with Retry-After: 1.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/runs")
                .header(AUTHORIZATION, format!("Bearer {token_a}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        resp.headers()
            .get(RETRY_AFTER)
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );
    let err_body: ApiErrorBody = read_json(resp).await;
    assert_eq!(err_body.code, "RATE_LIMITED");

    // GET /v1/health stays open (200 OK) even while Tenant A is rate-limited.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Tenant B still has its own independent bucket -> 200 OK!
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/runs")
                .header(AUTHORIZATION, format!("Bearer {token_b}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}
