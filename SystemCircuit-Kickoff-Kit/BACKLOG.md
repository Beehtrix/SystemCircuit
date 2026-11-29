# Prioritized backlog
| ID | Milestone | Owner | Dependency | Task / done evidence |
|---|---|---|---|---|
| B01 | M0 | Lead | none | workspace, CI, fmt/clippy/test green |
| B02 | M0 | OSS | none | pinned candidate audit, license/NOTICE, ADRs |
| B03 | M0 | Graph | none | versioned schema and independent fixture specs |
| B04 | M0 | QA | B03 | oracle tests for sequential/fork/join/unknown |
| B05 | M0 | Migration | none | synthetic C# + Rust endpoint contract and golden tests |
| B06 | M1 | Telemetry | B03 | OTLP importer limits/dedupe, invalid fixtures |
| B07 | M1 | Graph | B06 | temporal graph, gap/skew flags, property tests |
| B08 | M1 | Migration | B05 | real OTLP exports and canonical IDs on both apps |
| B09 | M2 | Graph | B07 | critical path/slack and evidence |
| B10 | M2 | CLI/UI | B09 | graph import/view/export, golden snapshots |
| B11 | M3 | Migration | B08 | parity runner, broken implementation fails |
| B12 | M3 | Graph | B09,B11 | cross-language mapping and regression compare |
| B13 | M3 | QA | B10,B12 | R1 evidence and overhead benchmark |
| B14 | M4 | Graph | B13 | fixed DAG simulation + pruning invariants |
| B15 | M4 | UI | B14 | interactive what-if with caveats, compare view |
| B16 | M5 | Experiments | B14 | manifest policy, randomized A/B runner, abort/rollback |
| B17 | M5 | QA | B16 | reproducible evidence bundle, profiler import checks |
| B18 | M6 | Migration | B17 | real owner-approved baseline and Rust parity |
| B19 | M6 | Experiments | B18 | one bottleneck hypothesis, measured optimization/negative result |
| B20 | M7 | SDK | B19 | stable REST/gRPC or JSON contract, .NET and Rust packages |
| B21 | M7 | Release | B20 | security/load/release docs, public synthetic demo |
Priority: M0 only authorized initially by kickoff; lead proposes next milestone after gate. Each ticket needs owner, branch, acceptance test, evidence path, dependencies and state. No broad implementation before B03 contracts and independent review. Parallel independent B01/B02/B03/B05 work; QA not authoring implementation under review.
