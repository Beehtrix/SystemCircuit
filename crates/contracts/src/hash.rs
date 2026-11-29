//! Deterministic SHA-256 hashing and canonical JSON serialization helpers.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ContractError;

/// Canonical hash algorithm identifier for SHA-256.
pub const HASH_ALGORITHM_SHA256: &str = "sha256";

/// Cryptographic digest identifying an immutable input or output artifact.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct ArtifactHash {
    /// Hash algorithm name (currently `"sha256"`).
    pub algorithm: String,
    /// Lowercase hexadecimal digest value.
    pub value: String,
}

impl ArtifactHash {
    /// Computes a SHA-256 [`ArtifactHash`] over raw bytes.
    pub fn sha256(bytes: &[u8]) -> Self {
        Self {
            algorithm: HASH_ALGORITHM_SHA256.to_owned(),
            value: sha256_hex(bytes),
        }
    }

    /// Computes a SHA-256 [`ArtifactHash`] over the canonical JSON encoding of `value`.
    pub fn from_canonical_json<T: Serialize>(value: &T) -> Result<Self, ContractError> {
        let bytes = canonical_json_bytes(value)?;
        Ok(Self::sha256(&bytes))
    }

    /// Validates that the hash algorithm and hex encoding are well-formed.
    pub fn validate(&self) -> Result<(), ContractError> {
        if self.algorithm != HASH_ALGORITHM_SHA256 {
            return Err(ContractError::Validation(format!(
                "unsupported artifact hash algorithm: {}",
                self.algorithm
            )));
        }
        if self.value.len() != 64 || !self.value.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ContractError::Validation(format!(
                "invalid sha256 hex digest: {}",
                self.value
            )));
        }
        Ok(())
    }
}

/// Computes a lowercase hexadecimal SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Serializes `value` into deterministic compact JSON bytes with lexicographically sorted keys.
///
/// Converting through `serde_json::Value` uses `BTreeMap`-backed object maps (when `preserve_order`
/// is disabled), ensuring deterministic key ordering across nested objects.
pub fn canonical_json_bytes<T: Serialize>(value: &T) -> Result<Vec<u8>, ContractError> {
    let json_value = serde_json::to_value(value).map_err(|err| {
        ContractError::Serialization(format!("failed converting to JSON value: {err}"))
    })?;
    serde_json::to_vec(&json_value).map_err(|err| {
        ContractError::Serialization(format!("failed serializing canonical JSON bytes: {err}"))
    })
}
