//! Local immutable trace bundle and content-addressed run store.
//!
//! Provides a filesystem-backed, deterministic, SHA-256 content-verified evidence store for
//! SystemCircuit runs (`runs/<run-id>/manifest.json` and associated artifacts) with strict
//! path-traversal prevention and zero external database or network dependencies.

#![forbid(unsafe_code)]

pub mod cloud;
pub mod spi;

#[cfg(feature = "cloud-object-store")]
pub use cloud::ObjectStoreRuntime;
pub use cloud::{open_cloud_store, ObjectStoreArtifactStore, ObjectStoreMetadataIndex};
pub use spi::{
    ArtifactStore, InMemoryArtifactStore, InMemoryMetadataIndex, MetadataIndex,
    StorageBackendConfig, TenantScopedStore,
};

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use systemcircuit_contracts::{
    canonical_json_bytes, sha256_hex, ArtifactHash, ContractError, HASH_ALGORITHM_SHA256,
    SCHEMA_VERSION_V1,
};

/// Canonical filename for the per-run manifest.
pub const MANIFEST_FILENAME: &str = "manifest.json";

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Returns `true` if `stem` (case-insensitive) is a Windows reserved device filename.
fn is_windows_reserved_name(stem: &str) -> bool {
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Validates that an identifier is safe for use as a single filesystem path component.
///
/// Strictly rejects empty strings, `.`, `..` (anywhere in the identifier), `/`, `\`, NUL bytes,
/// Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`..`COM9`, `LPT1`..`LPT9`,
/// case-insensitive, including with dot extensions such as `CON.json`), and any character outside
/// ASCII `[A-Za-z0-9._-]`.
pub fn validate_safe_id(id: &str) -> Result<(), ContractError> {
    if id.is_empty() {
        return Err(ContractError::Validation(
            "identifier must not be empty".to_owned(),
        ));
    }
    if id.contains('\0') {
        return Err(ContractError::Validation(
            "identifier must not contain NUL bytes".to_owned(),
        ));
    }
    if id.contains('/') || id.contains('\\') {
        return Err(ContractError::Validation(format!(
            "identifier must not contain path separators: {id}"
        )));
    }
    if id == "." || id.contains("..") {
        return Err(ContractError::Validation(format!(
            "identifier must not contain parent/current directory traversal: {id}"
        )));
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(ContractError::Validation(format!(
            "identifier contains disallowed characters (allowed: [A-Za-z0-9._-]): {id}"
        )));
    }
    let stem = id.split('.').next().unwrap_or(id);
    if is_windows_reserved_name(stem) {
        return Err(ContractError::Validation(format!(
            "identifier uses Windows reserved device name: {id}"
        )));
    }
    Ok(())
}

/// Validates that a relative artifact path within a run directory is safe and normalized.
///
/// Requires forward-slash separated segments where each segment satisfies [`validate_safe_id`],
/// rejects backslashes, leading/trailing slashes, empty segments, traversal, and direct writes
/// to `manifest.json`.
fn validate_safe_rel_path(rel_path: &str) -> Result<(), ContractError> {
    if rel_path.is_empty() {
        return Err(ContractError::Validation(
            "artifact relative path must not be empty".to_owned(),
        ));
    }
    if rel_path.contains('\0') {
        return Err(ContractError::Validation(
            "artifact relative path must not contain NUL bytes".to_owned(),
        ));
    }
    if rel_path.contains('\\') {
        return Err(ContractError::Validation(format!(
            "artifact relative path must use '/' separators only: {rel_path}"
        )));
    }
    if rel_path.starts_with('/') || rel_path.ends_with('/') {
        return Err(ContractError::Validation(format!(
            "artifact relative path must not start or end with '/': {rel_path}"
        )));
    }
    if rel_path == MANIFEST_FILENAME {
        return Err(ContractError::Validation(format!(
            "artifact relative path must not overwrite {MANIFEST_FILENAME}"
        )));
    }

    for segment in rel_path.split('/') {
        validate_safe_id(segment).map_err(|err| {
            ContractError::Validation(format!(
                "invalid segment in artifact relative path '{rel_path}': {err}"
            ))
        })?;
    }

    let path = Path::new(rel_path);
    if !path
        .components()
        .all(|component| matches!(component, Component::Normal(_)))
    {
        return Err(ContractError::Validation(format!(
            "artifact relative path contains non-normal path components: {rel_path}"
        )));
    }

    Ok(())
}

/// Checks `bytes` against the SHA-256 digest recorded for `rel_path` in `manifest`.
///
/// Returns [`ContractError::Integrity`] if the artifact is not recorded or its content changed.
pub fn verify_artifact_digest(
    manifest: &RunManifest,
    run_id: &str,
    rel_path: &str,
    bytes: &[u8],
) -> Result<(), ContractError> {
    let Some(expected) = manifest.artifacts.get(rel_path) else {
        return Err(ContractError::Integrity(format!(
            "artifact '{rel_path}' in run '{run_id}' is not recorded in the run manifest"
        )));
    };
    let actual = systemcircuit_contracts::sha256_hex(bytes);
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(ContractError::Integrity(format!(
            "artifact '{rel_path}' in run '{run_id}' does not match its recorded SHA-256 digest (expected {expected}, found {actual})"
        )));
    }
    Ok(())
}

/// Versioned manifest describing a run bundle and the SHA-256 digests of all its artifacts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunManifest {
    /// Contract schema version (currently `"1.0.0"`).
    pub schema_version: String,
    /// Safe unique identifier for this run.
    pub run_id: String,
    /// Source revision (e.g. git commit hash) evaluated in this run.
    pub source_revision: String,
    /// Workload identifier executed in this run.
    pub workload_id: String,
    /// UTC creation timestamp in RFC 3339 format (`YYYY-MM-DDTHH:MM:SSZ`).
    pub created_at_utc: String,
    /// Deterministic map of artifact relative path to lowercase SHA-256 hex digest.
    pub artifacts: BTreeMap<String, String>,
}

impl RunManifest {
    /// Validates manifest fields, artifact relative paths, and SHA-256 hex digests.
    pub fn validate(&self) -> Result<(), ContractError> {
        if self.schema_version != SCHEMA_VERSION_V1 {
            return Err(ContractError::Validation(format!(
                "unsupported run manifest schema_version: {}",
                self.schema_version
            )));
        }
        validate_safe_id(&self.run_id)?;
        if self.source_revision.trim().is_empty() {
            return Err(ContractError::Validation(
                "source_revision must not be empty".to_owned(),
            ));
        }
        if self.workload_id.trim().is_empty() {
            return Err(ContractError::Validation(
                "workload_id must not be empty".to_owned(),
            ));
        }
        if self.created_at_utc.trim().is_empty() {
            return Err(ContractError::Validation(
                "created_at_utc must not be empty".to_owned(),
            ));
        }
        for (rel_path, digest) in &self.artifacts {
            validate_safe_rel_path(rel_path)?;
            let hash = ArtifactHash {
                algorithm: HASH_ALGORITHM_SHA256.to_owned(),
                value: digest.clone(),
            };
            hash.validate()?;
        }
        Ok(())
    }
}

/// Local filesystem-backed content-addressed run store.
#[derive(Debug, Clone)]
pub struct LocalRunStore {
    root: PathBuf,
}

impl LocalRunStore {
    /// Creates the root directory if needed or opens an existing run store directory.
    pub fn create_or_open(root: impl Into<PathBuf>) -> Result<Self, ContractError> {
        let root = root.into();
        if root.exists() {
            if !root.is_dir() {
                return Err(ContractError::Validation(format!(
                    "run store root exists but is not a directory: {}",
                    root.display()
                )));
            }
        } else {
            fs::create_dir_all(&root).map_err(|err| {
                ContractError::Validation(format!(
                    "failed to create run store root '{}': {err}",
                    root.display()
                ))
            })?;
        }
        Ok(Self { root })
    }

    /// Returns the root directory of this store.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Initializes a new run directory and writes its initial `manifest.json`.
    pub fn init_run(
        &self,
        run_id: &str,
        source_revision: &str,
        workload_id: &str,
    ) -> Result<RunManifest, ContractError> {
        validate_safe_id(run_id)?;
        if source_revision.trim().is_empty() {
            return Err(ContractError::Validation(
                "source_revision must not be empty".to_owned(),
            ));
        }
        if workload_id.trim().is_empty() {
            return Err(ContractError::Validation(
                "workload_id must not be empty".to_owned(),
            ));
        }

        let run_dir = self.run_dir(run_id);
        let manifest_path = run_dir.join(MANIFEST_FILENAME);
        if manifest_path.exists() {
            return Err(ContractError::Validation(format!(
                "run already exists: {run_id}"
            )));
        }

        fs::create_dir_all(&run_dir).map_err(|err| {
            ContractError::Validation(format!(
                "failed to create run directory '{}': {err}",
                run_dir.display()
            ))
        })?;

        let manifest = RunManifest {
            schema_version: SCHEMA_VERSION_V1.to_owned(),
            run_id: run_id.to_owned(),
            source_revision: source_revision.to_owned(),
            workload_id: workload_id.to_owned(),
            created_at_utc: current_utc_rfc3339(),
            artifacts: BTreeMap::new(),
        };

        let manifest_bytes = canonical_json_bytes(&manifest)?;
        write_file_atomic(&manifest_path, &manifest_bytes)?;
        Ok(manifest)
    }

    /// Writes raw artifact bytes into the run directory and updates `manifest.json` with its
    /// SHA-256 digest.
    pub fn write_raw_artifact(
        &self,
        run_id: &str,
        rel_path: &str,
        bytes: &[u8],
    ) -> Result<ArtifactHash, ContractError> {
        validate_safe_id(run_id)?;
        validate_safe_rel_path(rel_path)?;

        let mut manifest = self.read_manifest(run_id)?;
        let hash = ArtifactHash::sha256(bytes);

        let artifact_path = self.artifact_path(run_id, rel_path);
        write_file_atomic(&artifact_path, bytes)?;

        manifest
            .artifacts
            .insert(rel_path.to_owned(), hash.value.clone());

        let manifest_path = self.run_dir(run_id).join(MANIFEST_FILENAME);
        let manifest_bytes = canonical_json_bytes(&manifest)?;
        write_file_atomic(&manifest_path, &manifest_bytes)?;

        Ok(hash)
    }

    /// Serializes `value` using canonical deterministic JSON bytes, writes it to the run
    /// directory, and records its SHA-256 digest in `manifest.json`.
    pub fn write_json_artifact<T: Serialize>(
        &self,
        run_id: &str,
        rel_path: &str,
        value: &T,
    ) -> Result<ArtifactHash, ContractError> {
        validate_safe_id(run_id)?;
        validate_safe_rel_path(rel_path)?;

        let bytes = canonical_json_bytes(value)?;
        self.write_raw_artifact(run_id, rel_path, &bytes)
    }

    /// Reads and validates `manifest.json` for `run_id`.
    pub fn read_manifest(&self, run_id: &str) -> Result<RunManifest, ContractError> {
        validate_safe_id(run_id)?;
        let manifest_path = self.run_dir(run_id).join(MANIFEST_FILENAME);
        let bytes = fs::read(&manifest_path).map_err(|err| {
            ContractError::Validation(format!("failed to read manifest for run '{run_id}': {err}"))
        })?;
        let manifest: RunManifest = serde_json::from_slice(&bytes).map_err(|err| {
            ContractError::Serialization(format!(
                "failed to parse manifest for run '{run_id}': {err}"
            ))
        })?;
        manifest.validate()?;
        if manifest.run_id != run_id {
            return Err(ContractError::Validation(format!(
                "manifest run_id mismatch: expected '{run_id}', found '{}'",
                manifest.run_id
            )));
        }
        Ok(manifest)
    }

    /// Reads and deserializes a JSON artifact from `run_id` at `rel_path`.
    pub fn read_json_artifact<T: DeserializeOwned>(
        &self,
        run_id: &str,
        rel_path: &str,
    ) -> Result<T, ContractError> {
        validate_safe_id(run_id)?;
        validate_safe_rel_path(rel_path)?;

        let artifact_path = self.artifact_path(run_id, rel_path);
        let bytes = fs::read(&artifact_path).map_err(|err| {
            ContractError::Validation(format!(
                "failed to read artifact '{rel_path}' in run '{run_id}': {err}"
            ))
        })?;
        let manifest = self.read_manifest(run_id)?;
        verify_artifact_digest(&manifest, run_id, rel_path, &bytes)?;
        serde_json::from_slice(&bytes).map_err(|err| {
            ContractError::Serialization(format!(
                "failed to parse JSON artifact '{rel_path}' in run '{run_id}': {err}"
            ))
        })
    }

    /// Re-hashes every artifact listed in `manifest.json` and verifies it matches its recorded
    /// SHA-256 digest.
    ///
    /// Returns `Ok(true)` if all artifacts exist and match their recorded digests, or
    /// `Err(ContractError::Validation(...))` if any artifact is missing, unreadable, or tampered.
    pub fn verify_run_integrity(&self, run_id: &str) -> Result<bool, ContractError> {
        validate_safe_id(run_id)?;
        let manifest = self.read_manifest(run_id)?;

        for (rel_path, expected_digest) in &manifest.artifacts {
            validate_safe_rel_path(rel_path)?;
            let artifact_path = self.artifact_path(run_id, rel_path);
            let bytes = fs::read(&artifact_path).map_err(|err| {
                ContractError::Validation(format!(
                    "missing or unreadable artifact '{rel_path}' in run '{run_id}': {err}"
                ))
            })?;
            let actual_digest = sha256_hex(&bytes);
            if actual_digest != *expected_digest {
                return Err(ContractError::Validation(format!(
                    "artifact integrity check failed for '{rel_path}' in run '{run_id}': \
                     expected sha256 {expected_digest}, got {actual_digest}"
                )));
            }
        }

        Ok(true)
    }

    /// Returns a deterministically sorted list of valid run IDs present in this store.
    pub fn list_runs(&self) -> Result<Vec<String>, ContractError> {
        let entries = fs::read_dir(&self.root).map_err(|err| {
            ContractError::Validation(format!(
                "failed to list runs in '{}': {err}",
                self.root.display()
            ))
        })?;

        let mut runs = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| {
                ContractError::Validation(format!("failed to read store directory entry: {err}"))
            })?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if !path.join(MANIFEST_FILENAME).is_file() {
                continue;
            }
            if let Some(name) = entry.file_name().to_str() {
                if validate_safe_id(name).is_ok() {
                    runs.push(name.to_owned());
                }
            }
        }

        runs.sort();
        Ok(runs)
    }

    /// Verifies run integrity first, then copies the verified manifest and all recorded artifacts
    /// into `dest_dir`.
    pub fn export_run(&self, run_id: &str, dest_dir: &Path) -> Result<RunManifest, ContractError> {
        self.verify_run_integrity(run_id)?;
        let manifest = self.read_manifest(run_id)?;

        fs::create_dir_all(dest_dir).map_err(|err| {
            ContractError::Validation(format!(
                "failed to create export directory '{}': {err}",
                dest_dir.display()
            ))
        })?;

        for rel_path in manifest.artifacts.keys() {
            let src_path = self.artifact_path(run_id, rel_path);
            let dst_path = join_rel_path(dest_dir, rel_path);
            let bytes = fs::read(&src_path).map_err(|err| {
                ContractError::Validation(format!(
                    "failed to read verified artifact '{rel_path}' during export: {err}"
                ))
            })?;
            write_file_atomic(&dst_path, &bytes)?;
        }

        let manifest_bytes = canonical_json_bytes(&manifest)?;
        write_file_atomic(&dest_dir.join(MANIFEST_FILENAME), &manifest_bytes)?;

        Ok(manifest)
    }

    /// Deletes a run directory and all of its artifacts from this store.
    pub fn delete_run(&self, run_id: &str) -> Result<(), ContractError> {
        validate_safe_id(run_id)?;
        let run_dir = self.run_dir(run_id);
        if !run_dir.exists() {
            return Err(ContractError::Validation(format!(
                "run does not exist: {run_id}"
            )));
        }
        fs::remove_dir_all(&run_dir).map_err(|err| {
            ContractError::Validation(format!(
                "failed to delete run '{run_id}' at '{}': {err}",
                run_dir.display()
            ))
        })?;
        Ok(())
    }

    /// Enforces a maximum retained run count by deterministically deleting the oldest runs
    /// beyond `max_runs`, ordered by `(manifest.created_at_utc, run_id)` ascending.
    ///
    /// Returns the list of deleted run IDs in deletion order.
    pub fn enforce_retention(&self, max_runs: usize) -> Result<Vec<String>, ContractError> {
        let runs = self.list_runs()?;
        if runs.len() <= max_runs {
            return Ok(Vec::new());
        }

        let mut dated_runs: Vec<(String, String)> = Vec::with_capacity(runs.len());
        for run_id in runs {
            let created_at = self
                .read_manifest(&run_id)
                .map(|m| m.created_at_utc)
                .unwrap_or_default();
            dated_runs.push((created_at, run_id));
        }

        dated_runs.sort();

        let delete_count = dated_runs.len() - max_runs;
        let mut deleted = Vec::with_capacity(delete_count);
        for (_, run_id) in dated_runs.into_iter().take(delete_count) {
            self.delete_run(&run_id)?;
            deleted.push(run_id);
        }

        Ok(deleted)
    }

    fn run_dir(&self, run_id: &str) -> PathBuf {
        self.root.join(run_id)
    }

    fn artifact_path(&self, run_id: &str, rel_path: &str) -> PathBuf {
        join_rel_path(&self.run_dir(run_id), rel_path)
    }
}

fn join_rel_path(base: &Path, rel_path: &str) -> PathBuf {
    let mut path = base.to_path_buf();
    for segment in rel_path.split('/') {
        path.push(segment);
    }
    path
}

fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), ContractError> {
    let parent = target.parent().ok_or_else(|| {
        ContractError::Validation(format!(
            "cannot determine parent directory for '{}'",
            target.display()
        ))
    })?;
    fs::create_dir_all(parent).map_err(|err| {
        ContractError::Validation(format!(
            "failed to create parent directory '{}': {err}",
            parent.display()
        ))
    })?;

    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".sc-tmp-{}-{seq}", std::process::id());
    let tmp_path = parent.join(tmp_name);

    let write_result = (|| -> std::io::Result<()> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(ContractError::Validation(format!(
            "failed to write temporary file '{}': {err}",
            tmp_path.display()
        )));
    }

    if let Err(rename_err) = fs::rename(&tmp_path, target) {
        if target.exists() {
            let _ = fs::remove_file(target);
            if let Err(retry_err) = fs::rename(&tmp_path, target) {
                let _ = fs::remove_file(&tmp_path);
                return Err(ContractError::Validation(format!(
                    "failed to replace '{}': {retry_err}",
                    target.display()
                )));
            }
        } else {
            let _ = fs::remove_file(&tmp_path);
            return Err(ContractError::Validation(format!(
                "failed to move temporary file into '{}': {rename_err}",
                target.display()
            )));
        }
    }

    Ok(())
}

fn current_utc_rfc3339() -> String {
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    format_unix_secs_rfc3339(unix_secs)
}

fn format_unix_secs_rfc3339(unix_secs: u64) -> String {
    let days = i64::try_from(unix_secs / 86_400).unwrap_or(0);
    let rem = unix_secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_epoch_and_known_dates() {
        assert_eq!(format_unix_secs_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(
            format_unix_secs_rfc3339(1_700_000_000),
            "2023-11-14T22:13:20Z"
        );
        // Leap day 2024-02-29T12:34:56Z
        assert_eq!(
            format_unix_secs_rfc3339(1_709_210_096),
            "2024-02-29T12:34:56Z"
        );
    }
}
