# Security Policy

SystemCircuit is designed as a **read-only-by-default**, **offline-capable**, **deterministic** causal observability platform. For the full threat model, resource limits, and trust-boundary matrix, see [docs/SECURITY-AND-LIMITS.md](docs/SECURITY-AND-LIMITS.md).

---

## Supported Versions

| Version | Supported |
| :--- | :--- |
| `0.1.0-alpha.0` (`main`) | Yes (active alpha development) |

---

## Reporting a Vulnerability

**Please do not open a public GitHub issue for security vulnerabilities.**

To report a security vulnerability privately:

1. Use **GitHub Private Vulnerability Reporting** (Security tab → *Report a vulnerability*) on the repository.
2. Include as much detail as possible:
   - Affected crate, SDK, endpoint, or CLI command.
   - Steps to reproduce or a minimal proof-of-concept payload.
   - Potential impact and any suggested mitigation.

### Response Expectations

- **Acknowledgement**: Within 3 business days.
- **Triage & Severity Assessment**: Within 7 business days.
- **Coordinated Disclosure**: We will work with you to validate, patch, and coordinate public disclosure once a fix is ready.

---

## Built-In Security Guarantees

SystemCircuit enforces the following security invariants across the codebase:

- **Memory Safety (`#![forbid(unsafe_code)]`)**: Enforced at the workspace lint level in `Cargo.toml` across all Rust crates.
- **Loopback-Only Default Binding**: `sc serve` and `systemcircuit-server` bind exclusively to `127.0.0.1:8090` by default. Non-loopback bindings are rejected with `PermissionDenied` unless explicitly opted in (`--allow-non-loopback` / `allow_non_loopback = true`) alongside authentication (`bearer_api_key` or `oidc_jwt`).
- **PII Redaction & Attribute Allowlist**: `sanitize_attributes` and `is_sensitive_key` unconditionally strip sensitive key tokens (`authorization`, `cookie`, `password`, `token`, `secret`, `connection_string`, `user_id`, `body`, `payload`) before persistence or export, retaining only approved `systemcircuit.*` and low-cardinality OpenTelemetry attributes. All language SDKs enforce equivalent sensitive-key guardrails at instrumentation time.
- **Gzip-Bomb Protection & Hard Ingest/Graph Limits**: OTLP HTTP/JSON/Protobuf ingestion enforces bounded decompression and strict `IngestLimits` (`max_payload_bytes = 10 MiB`, span/trace/attribute/link caps) and `GraphPolicy` caps (`max_nodes = 10,000`, `max_edges = 50,000`), returning `LimitExceeded` (`HTTP 413` / nonzero CLI exit) rather than exhausting memory.
- **Deny-by-Default Experiments**: `systemcircuit-experiments` restricts execution to an explicit environment allowlist (`local`, `ci`, `staging-isolated`), rejects expired or over-duration manifests (`max_allowed_duration_secs = 3600`), and enforces a mandatory behavioral parity gate before candidate arms run.
- **Path-Traversal Prevention & Tamper Detection**: All `run_id`, `tenant_id`, `trace_id`, and relative artifact paths are validated against strict ASCII allowlists (`validate_safe_id`, `validate_safe_rel_path`). Every stored artifact is SHA-256 content-addressed in `manifest.json` and verified on read and export.
- **Safe HTML/JS Escaping**: Generated HTML explorer views and external vendor log deep-links strictly escape graph attributes, disallow inline executable code from telemetry data, and reject non-`http(s)` URL schemes.
- **Zero AI/LLM Runtime Dependencies**: No telemetry data is ever transmitted to external AI/LLM providers.
