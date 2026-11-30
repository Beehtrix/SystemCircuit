#![cfg(feature = "oidc")]
#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, Request, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use http_body_util::BodyExt;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use serde_json::{json, Value};
use systemcircuit_server::{
    build_router_with_options, ListRunsResponse, OidcConfig, OidcJwtAuth, TenantAuthProvider,
};
use systemcircuit_store::LocalRunStore;
use tower::ServiceExt;

static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(1);

struct TempTestDir {
    path: PathBuf,
}

impl TempTestDir {
    fn new(prefix: &str) -> Self {
        let id = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("sc-oidc-test-{prefix}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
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

struct Es256TestKey {
    kid: String,
    encoding_key: EncodingKey,
    jwk: Value,
}

impl Es256TestKey {
    fn generate(kid: &str) -> Self {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
            .expect("generate ES256 PKCS#8 keypair");
        let key_pair =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
                .expect("parse ES256 keypair");
        let pub_bytes = key_pair.public_key().as_ref();
        assert_eq!(
            pub_bytes.len(),
            65,
            "uncompressed P-256 public key is 65 bytes"
        );
        assert_eq!(pub_bytes[0], 0x04, "uncompressed SEC1 prefix");

        let x = URL_SAFE_NO_PAD.encode(&pub_bytes[1..33]);
        let y = URL_SAFE_NO_PAD.encode(&pub_bytes[33..65]);

        let jwk = json!({
            "kty": "EC",
            "crv": "P-256",
            "alg": "ES256",
            "use": "sig",
            "kid": kid,
            "x": x,
            "y": y
        });

        let encoding_key = EncodingKey::from_ec_der(pkcs8.as_ref());
        Self {
            kid: kid.to_owned(),
            encoding_key,
            jwk,
        }
    }

    fn sign(&self, claims: &Value) -> String {
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(self.kid.clone());
        jsonwebtoken::encode(&header, claims, &self.encoding_key).expect("sign ES256 JWT")
    }
}

#[derive(Clone)]
struct MockIdpState {
    issuer_url: String,
    keys: Arc<Mutex<Vec<Value>>>,
    jwks_fetch_count: Arc<AtomicUsize>,
}

async fn handle_discovery(State(state): State<MockIdpState>) -> Json<Value> {
    Json(json!({
        "issuer": state.issuer_url,
        "jwks_uri": format!("{}/jwks.json", state.issuer_url),
        "id_token_signing_alg_values_supported": ["ES256", "RS256"]
    }))
}

async fn handle_jwks(State(state): State<MockIdpState>) -> Json<Value> {
    state.jwks_fetch_count.fetch_add(1, Ordering::SeqCst);
    let keys = state
        .keys
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    Json(json!({ "keys": keys }))
}

async fn spawn_mock_idp(
    initial_keys: Vec<Value>,
) -> (String, Arc<Mutex<Vec<Value>>>, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock OIDC IdP");
    let addr = listener.local_addr().expect("mock IdP local_addr");
    let issuer_url = format!("http://{addr}");
    let keys = Arc::new(Mutex::new(initial_keys));
    let jwks_fetch_count = Arc::new(AtomicUsize::new(0));

    let state = MockIdpState {
        issuer_url: issuer_url.clone(),
        keys: Arc::clone(&keys),
        jwks_fetch_count: Arc::clone(&jwks_fetch_count),
    };

    let router = Router::new()
        .route("/.well-known/openid-configuration", get(handle_discovery))
        .route("/jwks.json", get(handle_jwks))
        .with_state(state);

    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    (issuer_url, keys, jwks_fetch_count)
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after UNIX_EPOCH")
        .as_secs()
}

async fn get_runs_with_token(app: &Router, token: Option<&str>) -> (StatusCode, Value) {
    let mut builder = Request::builder().method("GET").uri("/v1/runs");
    if let Some(tok) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    let resp = app
        .clone()
        .oneshot(builder.body(Body::empty()).expect("build request"))
        .await
        .expect("execute request");
    let status = resp.status();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    let body: Value = serde_json::from_slice(&bytes).expect("parse JSON response");
    (status, body)
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn oidc_jwt_auth_covers_all_validation_and_rotation_cases() {
    let key1 = Es256TestKey::generate("key-1");
    let key2 = Es256TestKey::generate("key-2");

    let (issuer_url, active_keys, jwks_fetches) = spawn_mock_idp(vec![key1.jwk.clone()]).await;
    let audience = "systemcircuit-api";

    let mut cfg = OidcConfig::new(issuer_url.clone(), audience);
    cfg.clock_leeway_secs = 30;
    cfg.jwks_cache_ttl_secs = 300;

    let auth = Arc::new(OidcJwtAuth::new(cfg).expect("construct OidcJwtAuth"));

    let tmp = TempTestDir::new("oidc-full");
    let store = LocalRunStore::create_or_open(tmp.path()).expect("open LocalRunStore");
    // Pre-seed a run in tenant-alpha's partition to verify tenant isolation.
    let tenant_alpha_store =
        LocalRunStore::create_or_open(tmp.path().join("tenants").join("tenant-alpha"))
            .expect("open tenant-alpha store");
    tenant_alpha_store
        .init_run("run-alpha-1", "rev-1", "workload-a")
        .expect("init tenant-alpha run");

    let app = build_router_with_options(store, auth.clone(), None);
    let now = now_unix_secs();

    // 0. Health endpoint remains open without credentials.
    let health_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/health")
                .body(Body::empty())
                .expect("build health request"),
        )
        .await
        .expect("call health");
    assert_eq!(health_resp.status(), StatusCode::OK);

    // 1. Valid token -> 200 OK + tenant-partitioned run isolation.
    let valid_alpha_token = key1.sign(&json!({
        "iss": issuer_url,
        "aud": audience,
        "sub": "svc-alpha",
        "tenant_id": "tenant-alpha",
        "scope": "runs:read runs:write",
        "nbf": now.saturating_sub(10),
        "exp": now + 600
    }));
    let (status, body) = get_runs_with_token(&app, Some(&valid_alpha_token)).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "valid ES256 JWT must succeed: {body}"
    );
    let runs: ListRunsResponse = serde_json::from_value(body).expect("parse ListRunsResponse");
    assert_eq!(runs.runs, vec!["run-alpha-1".to_owned()]);
    assert_eq!(jwks_fetches.load(Ordering::SeqCst), 1);

    // Verify TenantContext scopes (both space-separated string and JSON array).
    let ctx_alpha = auth
        .authenticate(Some(&format!("Bearer {valid_alpha_token}")))
        .expect("authenticate valid alpha token");
    assert_eq!(ctx_alpha.tenant_id, "tenant-alpha");
    assert_eq!(ctx_alpha.subject, "svc-alpha");
    assert_eq!(ctx_alpha.scopes, vec!["runs:read", "runs:write"]);

    // Second tenant sees an empty run list (isolated from tenant-alpha) and uses cached JWKS.
    let valid_beta_token = key1.sign(&json!({
        "iss": issuer_url,
        "aud": audience,
        "sub": "svc-beta",
        "tenant_id": "tenant-beta",
        "scope": ["runs:read", "graphs:read"],
        "exp": now + 600
    }));
    let (status, body) = get_runs_with_token(&app, Some(&valid_beta_token)).await;
    assert_eq!(status, StatusCode::OK);
    let beta_runs: ListRunsResponse = serde_json::from_value(body).expect("parse beta runs");
    assert!(
        beta_runs.runs.is_empty(),
        "tenant-beta must not see tenant-alpha runs"
    );
    assert_eq!(
        jwks_fetches.load(Ordering::SeqCst),
        1,
        "JWKS should be served from TTL cache without refetching"
    );

    // 2. Expired token -> 401 Unauthorized.
    let expired_token = key1.sign(&json!({
        "iss": issuer_url,
        "aud": audience,
        "sub": "svc-alpha",
        "tenant_id": "tenant-alpha",
        "exp": now.saturating_sub(300)
    }));
    let (status, _) = get_runs_with_token(&app, Some(&expired_token)).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "expired token must be rejected"
    );

    // 3. Wrong audience -> 401 Unauthorized.
    let wrong_aud_token = key1.sign(&json!({
        "iss": issuer_url,
        "aud": "wrong-audience",
        "sub": "svc-alpha",
        "tenant_id": "tenant-alpha",
        "exp": now + 600
    }));
    let (status, _) = get_runs_with_token(&app, Some(&wrong_aud_token)).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "wrong audience must be rejected"
    );

    // 4. Wrong issuer -> 401 Unauthorized.
    let wrong_iss_token = key1.sign(&json!({
        "iss": "https://untrusted-issuer.example.com",
        "aud": audience,
        "sub": "svc-alpha",
        "tenant_id": "tenant-alpha",
        "exp": now + 600
    }));
    let (status, _) = get_runs_with_token(&app, Some(&wrong_iss_token)).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "wrong issuer must be rejected"
    );

    // 5. Unknown `kid` -> triggers JWKS refetch -> rotated `key-2` succeeds with 200 OK!
    {
        let mut keys_guard = active_keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        keys_guard.push(key2.jwk.clone());
    }
    let rotated_key2_token = key2.sign(&json!({
        "iss": issuer_url,
        "aud": audience,
        "sub": "svc-alpha-rotated",
        "tenant_id": "tenant-alpha",
        "exp": now + 600
    }));
    let (status, body) = get_runs_with_token(&app, Some(&rotated_key2_token)).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "rotated key-2 token must trigger JWKS refetch and succeed: {body}"
    );
    assert_eq!(
        jwks_fetches.load(Ordering::SeqCst),
        2,
        "unknown kid must trigger a JWKS refetch"
    );

    // Genuinely unknown `kid` fails with 401 Unauthorized even after refetch.
    let unknown_key = Es256TestKey::generate("key-unknown");
    let unknown_kid_token = unknown_key.sign(&json!({
        "iss": issuer_url,
        "aud": audience,
        "sub": "svc-alpha",
        "tenant_id": "tenant-alpha",
        "exp": now + 600
    }));
    let (status, _) = get_runs_with_token(&app, Some(&unknown_kid_token)).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "genuinely unknown kid must return 401"
    );
    // The refetch for key-2 just happened, so an unknown `kid` inside the minimum refetch
    // interval must be rejected WITHOUT contacting the identity provider again.
    assert_eq!(
        jwks_fetches.load(Ordering::SeqCst),
        2,
        "unknown kid within min_jwks_refetch_secs must not trigger another JWKS fetch"
    );

    // A burst of random `kid` values must not cause any outbound JWKS fetches.
    for i in 0..20 {
        let random_key = Es256TestKey::generate(&format!("random-kid-{i}"));
        let token = random_key.sign(&json!({
            "iss": issuer_url,
            "aud": audience,
            "sub": "svc-attacker",
            "tenant_id": "tenant-alpha",
            "exp": now + 600
        }));
        let (status, _) = get_runs_with_token(&app, Some(&token)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(
        jwks_fetches.load(Ordering::SeqCst),
        2,
        "random kid burst must be throttled"
    );

    // Forged signature: a token claiming the trusted `kid` "key-1" but signed by a different key.
    let forged_key = Es256TestKey::generate("key-1");
    let forged_token = forged_key.sign(&json!({
        "iss": issuer_url,
        "aud": audience,
        "sub": "svc-forger",
        "tenant_id": "tenant-alpha",
        "exp": now + 600
    }));
    let (status, _) = get_runs_with_token(&app, Some(&forged_token)).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "token with a trusted kid but a forged signature must be rejected"
    );

    // Not-yet-valid token (`nbf` well beyond the clock leeway) must be rejected.
    let future_nbf_token = key1.sign(&json!({
        "iss": issuer_url,
        "aud": audience,
        "sub": "svc-alpha",
        "tenant_id": "tenant-alpha",
        "nbf": now + 3600,
        "exp": now + 7200
    }));
    let (status, _) = get_runs_with_token(&app, Some(&future_nbf_token)).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "token with a future nbf must be rejected"
    );

    // Missing `exp` must be rejected.
    let no_exp_token = key1.sign(&json!({
        "iss": issuer_url,
        "aud": audience,
        "sub": "svc-alpha",
        "tenant_id": "tenant-alpha"
    }));
    let (status, _) = get_runs_with_token(&app, Some(&no_exp_token)).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "token without exp must be rejected"
    );

    // 6. Missing `tenant_claim` or unsafe path-traversal `tenant_claim` -> 401 Unauthorized.
    let missing_tenant_token = key1.sign(&json!({
        "iss": issuer_url,
        "aud": audience,
        "sub": "svc-no-tenant",
        "exp": now + 600
    }));
    let (status, _) = get_runs_with_token(&app, Some(&missing_tenant_token)).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "missing tenant_claim must return 401"
    );

    let traversal_tenant_token = key1.sign(&json!({
        "iss": issuer_url,
        "aud": audience,
        "sub": "svc-evil",
        "tenant_id": "../escape",
        "exp": now + 600
    }));
    let (status, _) = get_runs_with_token(&app, Some(&traversal_tenant_token)).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "path-traversal tenant_claim must return 401"
    );

    // 7. `HS256` and `alg: none` tokens -> 401 Unauthorized!
    let mut hs_header = Header::new(Algorithm::HS256);
    hs_header.kid = Some("key-1".to_owned());
    let hs256_token = jsonwebtoken::encode(
        &hs_header,
        &json!({
            "iss": issuer_url,
            "aud": audience,
            "sub": "svc-hs256",
            "tenant_id": "tenant-alpha",
            "exp": now + 600
        }),
        &EncodingKey::from_secret(b"symmetric-secret-key"),
    )
    .expect("sign HS256 token");
    let (status, _) = get_runs_with_token(&app, Some(&hs256_token)).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "HS256 token must be rejected"
    );

    let alg_none_header = URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT","kid":"key-1"}"#);
    let alg_none_payload = URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&json!({
            "iss": issuer_url,
            "aud": audience,
            "sub": "svc-none",
            "tenant_id": "tenant-alpha",
            "exp": now + 600
        }))
        .expect("serialize alg:none payload"),
    );
    let alg_none_token = format!("{alg_none_header}.{alg_none_payload}.");
    let (status, _) = get_runs_with_token(&app, Some(&alg_none_token)).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "alg:none token must be rejected"
    );
}

#[test]
fn oidc_issuer_must_be_https_except_for_loopback() {
    let accepted = [
        "https://idp.example.com",
        "https://idp.example.com/realms/prod",
        "http://127.0.0.1:8080",
        "http://localhost:9000/issuer",
        "http://[::1]:8443",
    ];
    for issuer in accepted {
        OidcConfig::new(issuer, "aud")
            .validate()
            .unwrap_or_else(|err| panic!("issuer '{issuer}' should be accepted: {err}"));
    }

    let rejected = [
        "http://idp.example.com",
        "http://10.0.0.5:8080",
        "http://localhost.evil.example.com",
        "http://user@127.0.0.1:8080",
        "ftp://idp.example.com",
    ];
    for issuer in rejected {
        assert!(
            OidcConfig::new(issuer, "aud").validate().is_err(),
            "issuer '{issuer}' must be rejected"
        );
    }
}
