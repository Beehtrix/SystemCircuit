//! Security attribute allowlist and sensitive-key redaction helpers.

use std::collections::BTreeMap;

/// Explicitly denied sensitive attribute key tokens per `SECURITY.md`.
///
/// Any attribute whose lowercase key equals or contains one of these tokens is always stripped,
/// even if mistakenly passed in an allowlist.
pub const BLOCKED_SENSITIVE_KEYS: &[&str] = &[
    "authorization",
    "cookie",
    "password",
    "token",
    "secret",
    "connection_string",
    "user_id",
    "body",
    "payload",
];

/// Default safe attribute allowlist for SystemCircuit telemetry ingestion.
pub const DEFAULT_ATTRIBUTE_ALLOWLIST: &[&str] = &[
    "systemcircuit.operation.id",
    "systemcircuit.scenario.id",
    "systemcircuit.experiment.arm",
    "http.request.method",
    "http.route",
    "http.response.status_code",
    "db.system",
    "db.operation.name",
    "rpc.service",
    "rpc.method",
    "messaging.system",
    "messaging.operation",
    "retry.attempt",
];

/// Returns `true` if `key` matches any blocked sensitive attribute token (case-insensitive).
pub fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    BLOCKED_SENSITIVE_KEYS
        .iter()
        .any(|blocked| lower == *blocked || lower.contains(blocked))
}

/// Filters `attributes` to only keys present in `allowlist` while unconditionally stripping any
/// key matching [`BLOCKED_SENSITIVE_KEYS`].
pub fn sanitize_attributes(
    attributes: &BTreeMap<String, String>,
    allowlist: &[&str],
) -> BTreeMap<String, String> {
    let mut sanitized = BTreeMap::new();
    for (key, value) in attributes {
        if is_sensitive_key(key) {
            continue;
        }
        if allowlist.contains(&key.as_str()) {
            sanitized.insert(key.clone(), value.clone());
        }
    }
    sanitized
}
