# ADR-0005: Local-First Storage and Content-Addressed Evidence Strategy

- **Status**: Accepted (M0)
- **Date**: 2026-11-29
- **Owner**: Lead Architect (B01)

## Context
R1/R2 must run locally from a clean checkout without requiring an external database server, SaaS account, or Kubernetes cluster, while maintaining tamper-evident provenance for every claim and experiment.

## Decision
1. **Local immutable bundles (R1)**: Store raw trace bundles, normalized graphs, comparisons, and experiment artifacts under `runs/<run-id>/` (git-ignored by default for privacy).
2. **Content addressing**: Hash every input and output artifact using SHA-256 (`ArtifactHash`) and record hashes in `manifest.json` and `GraphSnapshot.artifact_hashes`.
3. **Local metadata index (R2)**: Use embedded SQLite metadata alongside immutable filesystem artifacts; no mandatory external database server in R1–R3.
4. **Remote adapters (R4, deferred)**: Define storage traits so optional PostgreSQL/object storage can be added in R4 only if adoption warrants.
5. **Privacy and redaction**: Redact sensitive fields via attribute allowlists before persistence or export. Never commit private migration traces or employer source code to the public repository.

## Consequences
- Zero external infrastructure needed to run R1/R2 CLI, explorer, and CI oracle suites.
- Full cryptographic traceability from any report claim back to immutable raw inputs.

## Status Update (2026-11-30)

Decision 3 (embedded SQLite metadata index) was **not implemented**; no SQLite dependency exists in the workspace. The decision text above is kept for history. The actual implementation behind the `MetadataIndex` SPI (`crates/store/src/spi.rs`) is:

- **Local filesystem store (default)**: each run directory holds its own canonical `manifest.json` (run metadata plus the SHA-256 digest of every artifact) next to `traces/`, `graphs/`, and `analysis/`; there is no separate index database. Listing runs walks the run directories.
- **Object storage (opt-in `cloud-aws` / `cloud-azure` / `cloud-gcp` / `cloud-storage` features)**: `ObjectStoreMetadataIndex` (`crates/store/src/cloud.rs`) stores each `RunManifest` as a canonical JSON object at `<prefix>/tenants/<tenant_id>/manifests/<run_id>.json` in the same bucket/container as the artifacts.
- **Tests**: `InMemoryMetadataIndex`.

Decision 4 is likewise superseded in part: object-storage adapters (S3 / S3-compatible, Azure Blob, GCS) now exist behind opt-in Cargo features; PostgreSQL remains unimplemented.
