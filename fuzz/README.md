# SystemCircuit Fuzz Targets

This directory contains `cargo-fuzz` / `libFuzzer` targets for untrusted input boundaries in
SystemCircuit:

- `fuzz_ingest_otlp`: Fuzzes `systemcircuit_ingest::normalize_auto` across raw JSON, raw OTLP
  protobuf, and gzip-compressed payloads with bounded `IngestLimits` (including the 20:1
  decompression-ratio cap).
- `fuzz_contracts_json`: Fuzzes `serde_json` deserialization, `.validate()`, and deterministic
  `canonical_json_bytes` serialization for v1 contract types (`GraphSnapshot`, `ComparisonReport`,
  `ExperimentManifest`, `EvidenceRecord`, `SimulationRequest`).

## Running with `cargo-fuzz`

Install `cargo-fuzz` and a Rust nightly toolchain (Linux/macOS or WSL2 recommended for `libFuzzer`):

```bash
rustup toolchain install nightly
cargo install cargo-fuzz
```

Run a fuzz target from the repository root:

```bash
cargo +nightly fuzz run fuzz_ingest_otlp -- -max_total_time=60
cargo +nightly fuzz run fuzz_contracts_json -- -max_total_time=60
```

## Deterministic In-Tree Regression Corpus

For stable-toolchain CI (including Windows), `crates/ingest/tests/ingest_otlp.rs` also runs a
deterministic 60-case adversarial fuzz-corpus test (`adversarial_fuzz_corpus_never_panics`)
against `normalize_auto` on every `cargo test`.
