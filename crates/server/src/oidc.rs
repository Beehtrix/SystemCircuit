//! OIDC / JWT multi-tenant authentication provider (`OidcJwtAuth`).
//!
//! [`OidcConfig`] is always available so [`crate::ServerConfig`] compiles without optional
//! network/crypto crates in the default offline build. The runtime OIDC discovery, JWKS caching,
//! refresh-on-unknown-`kid`, and JWT verification implementation ([`OidcJwtAuth`]) is gated
//! behind Cargo feature `oidc`.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use systemcircuit_contracts::ContractError;

#[cfg(feature = "oidc")]
use std::future::Future;
#[cfg(feature = "oidc")]
use std::sync::{Arc, Mutex};
#[cfg(feature = "oidc")]
use std::time::{Duration, Instant};

#[cfg(feature = "oidc")]
use jsonwebtoken::jwk::{Jwk, JwkSet};
#[cfg(feature = "oidc")]
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
#[cfg(feature = "oidc")]
use systemcircuit_store::validate_safe_id;

#[cfg(feature = "oidc")]
use crate::spi::{TenantAuthProvider, TenantContext};

/// Default JWT claim name carrying the SystemCircuit tenant identifier.
pub const DEFAULT_OIDC_TENANT_CLAIM: &str = "tenant_id";

/// Default JWT claim name carrying authorization scopes.
pub const DEFAULT_OIDC_SCOPES_CLAIM: &str = "scope";

/// Default JWKS cache TTL in seconds (5 minutes).
pub const DEFAULT_OIDC_JWKS_CACHE_TTL_SECS: u64 = 300;

/// Default clock skew leeway in seconds for `exp` / `nbf` validation.
pub const DEFAULT_OIDC_CLOCK_LEEWAY_SECS: u64 = 60;

/// HTTP client timeout in seconds for OIDC discovery and JWKS fetches.
#[cfg(feature = "oidc")]
const OIDC_HTTP_TIMEOUT_SECS: u64 = 10;

/// Configuration for OIDC / JWT authentication (`--auth oidc`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OidcConfig {
    /// OIDC issuer URL (e.g. `https://accounts.example.com`). Discovery fetches
    /// `{issuer_url}/.well-known/openid-configuration`.
    pub issuer_url: String,
    /// Expected JWT `aud` claim value.
    pub audience: String,
    /// JWT claim name containing the tenant identifier (defaults to `"tenant_id"`).
    pub tenant_claim: String,
    /// JWT claim name containing scopes as a space-separated string or JSON string array
    /// (defaults to `"scope"`).
    pub scopes_claim: String,
    /// JWKS cache time-to-live in seconds (defaults to `300`).
    pub jwks_cache_ttl_secs: u64,
    /// Clock leeway in seconds applied to `exp` and `nbf` validation (defaults to `60`).
    pub clock_leeway_secs: u64,
}

impl OidcConfig {
    /// Creates an [`OidcConfig`] with standard defaults for `tenant_claim`, `scopes_claim`,
    /// `jwks_cache_ttl_secs`, and `clock_leeway_secs`.
    pub fn new(issuer_url: impl Into<String>, audience: impl Into<String>) -> Self {
        Self {
            issuer_url: issuer_url.into(),
            audience: audience.into(),
            tenant_claim: DEFAULT_OIDC_TENANT_CLAIM.to_owned(),
            scopes_claim: DEFAULT_OIDC_SCOPES_CLAIM.to_owned(),
            jwks_cache_ttl_secs: DEFAULT_OIDC_JWKS_CACHE_TTL_SECS,
            clock_leeway_secs: DEFAULT_OIDC_CLOCK_LEEWAY_SECS,
        }
    }

    /// Validates that required OIDC configuration fields are non-empty and well-formed.
    pub fn validate(&self) -> Result<(), ContractError> {
        let issuer = self.issuer_url.trim();
        if issuer.is_empty() {
            return Err(ContractError::Validation(
                "--oidc-issuer must not be empty when --auth oidc is configured".to_owned(),
            ));
        }
        if issuer.contains('\0') || issuer.bytes().any(|b| b.is_ascii_whitespace()) {
            return Err(ContractError::Validation(
                "--oidc-issuer must not contain whitespace or NUL bytes".to_owned(),
            ));
        }
        if !(issuer.starts_with("https://") || issuer.starts_with("http://")) {
            return Err(ContractError::Validation(format!(
                "--oidc-issuer must start with 'https://' or 'http://': '{issuer}'"
            )));
        }

        if self.audience.trim().is_empty() || self.audience.contains('\0') {
            return Err(ContractError::Validation(
                "--oidc-audience must be a non-empty string when --auth oidc is configured"
                    .to_owned(),
            ));
        }

        if self.tenant_claim.trim().is_empty() || self.tenant_claim.contains('\0') {
            return Err(ContractError::Validation(
                "--oidc-tenant-claim must be a non-empty string".to_owned(),
            ));
        }

        if self.scopes_claim.trim().is_empty() || self.scopes_claim.contains('\0') {
            return Err(ContractError::Validation(
                "--oidc-scopes-claim must be a non-empty string".to_owned(),
            ));
        }

        Ok(())
    }
}

#[cfg(feature = "oidc")]
#[derive(Debug)]
struct OidcRuntimeInner {
    runtime: Option<tokio::runtime::Runtime>,
}

#[cfg(feature = "oidc")]
impl Drop for OidcRuntimeInner {
    fn drop(&mut self) {
        if let Some(rt) = self.runtime.take() {
            if tokio::runtime::Handle::try_current().is_ok() {
                rt.shutdown_background();
            } else {
                drop(rt);
            }
        }
    }
}

#[cfg(feature = "oidc")]
#[derive(Debug, Clone)]
struct OidcRuntime {
    inner: Arc<OidcRuntimeInner>,
}

#[cfg(feature = "oidc")]
impl OidcRuntime {
    fn new() -> Result<Self, ContractError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("sc-oidc-auth")
            .build()
            .map_err(|err| {
                ContractError::Validation(format!("failed to initialize OIDC Tokio runtime: {err}"))
            })?;
        Ok(Self {
            inner: Arc::new(OidcRuntimeInner {
                runtime: Some(runtime),
            }),
        })
    }

    fn execute<F, T>(&self, future: F) -> Result<T, ContractError>
    where
        F: Future<Output = Result<T, ContractError>> + Send + 'static,
        T: Send + 'static,
    {
        let runtime = self.inner.runtime.as_ref().ok_or_else(|| {
            ContractError::PermissionDenied("OIDC runtime has been shut down".to_owned())
        })?;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        runtime.spawn(async move {
            let outcome = future.await;
            let _ = tx.send(outcome);
        });
        rx.recv().map_err(|err| {
            ContractError::PermissionDenied(format!(
                "OIDC runtime task terminated unexpectedly: {err}"
            ))
        })?
    }
}

#[cfg(feature = "oidc")]
#[derive(Debug, Clone)]
struct CachedJwks {
    jwks_uri: String,
    jwks: JwkSet,
    fetched_at: Instant,
}

#[cfg(feature = "oidc")]
#[derive(Debug, Deserialize)]
struct OidcDiscoveryDocument {
    jwks_uri: String,
}

/// OIDC / JWT [`TenantAuthProvider`] supporting OpenID Connect discovery, TTL-cached JWKS,
/// automatic refresh on unknown `kid`, strict `RS256`/`ES256` algorithm allowlisting, and
/// configurable tenant/scopes claim extraction.
#[cfg(feature = "oidc")]
#[derive(Debug)]
pub struct OidcJwtAuth {
    config: OidcConfig,
    client: reqwest::Client,
    runtime: OidcRuntime,
    cache: Mutex<Option<CachedJwks>>,
}

#[cfg(feature = "oidc")]
impl OidcJwtAuth {
    /// Constructs a new [`OidcJwtAuth`] after validating `config`.
    pub fn new(config: OidcConfig) -> Result<Self, ContractError> {
        config.validate()?;
        let runtime = OidcRuntime::new()?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(OIDC_HTTP_TIMEOUT_SECS))
            .build()
            .map_err(|err| {
                ContractError::Validation(format!("failed to build OIDC HTTP client: {err}"))
            })?;

        Ok(Self {
            config,
            client,
            runtime,
            cache: Mutex::new(None),
        })
    }

    /// Returns the active [`OidcConfig`].
    pub fn config(&self) -> &OidcConfig {
        &self.config
    }

    fn resolve_jwk(&self, kid: Option<&str>) -> Result<Jwk, ContractError> {
        let ttl = Duration::from_secs(self.config.jwks_cache_ttl_secs);

        let cached_jwks_uri = {
            let guard = self
                .cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(ref cached) = *guard {
                if cached.fetched_at.elapsed() < ttl {
                    if let Some(jwk) = find_jwk(&cached.jwks, kid) {
                        return Ok(jwk.clone());
                    }
                    // Cache is fresh, but `kid` was not found — refresh from known `jwks_uri` once.
                    Some(cached.jwks_uri.clone())
                } else {
                    // Cache expired — re-run discovery + JWKS fetch.
                    None
                }
            } else {
                None
            }
        };

        let (jwks_uri, jwks) = self.fetch_jwks(cached_jwks_uri)?;
        let matched = find_jwk(&jwks, kid).cloned();

        {
            let mut guard = self
                .cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *guard = Some(CachedJwks {
                jwks_uri,
                jwks,
                fetched_at: Instant::now(),
            });
        }

        matched.ok_or_else(|| {
            ContractError::PermissionDenied("signing key (kid) not found in OIDC JWKS".to_owned())
        })
    }

    fn fetch_jwks(
        &self,
        existing_jwks_uri: Option<String>,
    ) -> Result<(String, JwkSet), ContractError> {
        let client = self.client.clone();
        let issuer_url = self.config.issuer_url.clone();

        self.runtime.execute(async move {
            let jwks_uri = if let Some(uri) = existing_jwks_uri {
                uri
            } else {
                let discovery_url = format!(
                    "{}/.well-known/openid-configuration",
                    issuer_url.trim_end_matches('/')
                );
                let resp = client.get(&discovery_url).send().await.map_err(|err| {
                    ContractError::PermissionDenied(format!(
                        "failed to fetch OIDC discovery document '{discovery_url}': {err}"
                    ))
                })?;
                if !resp.status().is_success() {
                    return Err(ContractError::PermissionDenied(format!(
                        "OIDC discovery endpoint '{discovery_url}' returned HTTP {}",
                        resp.status()
                    )));
                }
                let doc: OidcDiscoveryDocument = resp.json().await.map_err(|err| {
                    ContractError::PermissionDenied(format!(
                        "failed to parse OIDC discovery document '{discovery_url}': {err}"
                    ))
                })?;
                if doc.jwks_uri.trim().is_empty() {
                    return Err(ContractError::PermissionDenied(
                        "OIDC discovery document contained empty jwks_uri".to_owned(),
                    ));
                }
                doc.jwks_uri
            };

            let resp = client.get(&jwks_uri).send().await.map_err(|err| {
                ContractError::PermissionDenied(format!(
                    "failed to fetch OIDC JWKS from '{jwks_uri}': {err}"
                ))
            })?;
            if !resp.status().is_success() {
                return Err(ContractError::PermissionDenied(format!(
                    "OIDC JWKS endpoint '{jwks_uri}' returned HTTP {}",
                    resp.status()
                )));
            }
            let jwks: JwkSet = resp.json().await.map_err(|err| {
                ContractError::PermissionDenied(format!(
                    "failed to parse OIDC JWKS from '{jwks_uri}': {err}"
                ))
            })?;

            Ok((jwks_uri, jwks))
        })
    }
}

#[cfg(feature = "oidc")]
impl TenantAuthProvider for OidcJwtAuth {
    fn provider_name(&self) -> &'static str {
        "oidc-jwt"
    }

    fn authenticate(
        &self,
        authorization_header: Option<&str>,
    ) -> Result<TenantContext, ContractError> {
        let token = extract_bearer_token(authorization_header)?;

        let header = jsonwebtoken::decode_header(token)
            .map_err(|err| ContractError::PermissionDenied(format!("invalid JWT header: {err}")))?;

        if !matches!(header.alg, Algorithm::RS256 | Algorithm::ES256) {
            return Err(ContractError::PermissionDenied(format!(
                "unsupported JWT algorithm '{:?}'; only RS256 and ES256 are allowed",
                header.alg
            )));
        }

        let jwk = self.resolve_jwk(header.kid.as_deref())?;
        let decoding_key = DecodingKey::from_jwk(&jwk).map_err(|err| {
            ContractError::PermissionDenied(format!("failed to construct JWK decoding key: {err}"))
        })?;

        let mut validation = Validation::new(header.alg);
        validation.set_issuer(&[self.config.issuer_url.as_str()]);
        validation.set_audience(&[self.config.audience.as_str()]);
        validation.validate_exp = true;
        validation.validate_nbf = true;
        validation.leeway = self.config.clock_leeway_secs;
        validation.set_required_spec_claims(&["exp", "iss", "aud"]);

        let token_data = jsonwebtoken::decode::<serde_json::Map<String, serde_json::Value>>(
            token,
            &decoding_key,
            &validation,
        )
        .map_err(|err| ContractError::PermissionDenied(format!("JWT validation failed: {err}")))?;

        let claims = token_data.claims;

        let tenant_id = match claims.get(&self.config.tenant_claim) {
            Some(serde_json::Value::String(raw)) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() || validate_safe_id(trimmed).is_err() {
                    return Err(ContractError::PermissionDenied(
                        "missing or invalid tenant claim".to_owned(),
                    ));
                }
                trimmed.to_owned()
            }
            _ => {
                return Err(ContractError::PermissionDenied(
                    "missing or invalid tenant claim".to_owned(),
                ));
            }
        };

        let subject = match claims.get("sub") {
            Some(serde_json::Value::String(s)) if !s.trim().is_empty() => s.trim().to_owned(),
            _ => "unknown".to_owned(),
        };

        let scopes = extract_scopes(claims.get(&self.config.scopes_claim));

        Ok(TenantContext {
            tenant_id,
            subject,
            scopes,
        })
    }
}

#[cfg(feature = "oidc")]
fn extract_bearer_token(authorization_header: Option<&str>) -> Result<&str, ContractError> {
    let header = authorization_header.ok_or_else(|| {
        ContractError::PermissionDenied("missing Authorization header".to_owned())
    })?;
    let trimmed = header.trim();
    let token = trimmed.strip_prefix("Bearer ").ok_or_else(|| {
        ContractError::PermissionDenied(
            "Authorization header must use 'Bearer <token>' scheme".to_owned(),
        )
    })?;
    let token = token.trim();
    if token.is_empty() {
        return Err(ContractError::PermissionDenied(
            "Bearer token must not be empty".to_owned(),
        ));
    }
    Ok(token)
}

#[cfg(feature = "oidc")]
fn find_jwk<'a>(jwks: &'a JwkSet, kid: Option<&str>) -> Option<&'a Jwk> {
    match kid {
        Some(target_kid) => jwks.find(target_kid),
        None if jwks.keys.len() == 1 => jwks.keys.first(),
        None => None,
    }
}

#[cfg(feature = "oidc")]
fn extract_scopes(value: Option<&serde_json::Value>) -> Vec<String> {
    let mut scopes = match value {
        Some(serde_json::Value::String(s)) => s
            .split_whitespace()
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect(),
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str())
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    };
    scopes.sort();
    scopes.dedup();
    scopes
}
