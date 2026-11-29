# Milestone roadmap
Define entire architecture and contracts upfront; implement incrementally. Dates are planning estimates only and gates dominate schedule.
| Milestone | Scope | Acceptance |
|---|---|---|
| M0 | bootstrap Rust workspace, ADRs, OSS audits, schema and fixture oracles | clean build/test, audited candidate decisions, approved graph semantics |
| M1 | offline OTLP ingestion and execution graph | fixtures including invalid inputs and real C#/Rust trace bundles |
| M2 | critical path, attribution, CLI and basic explorer | exact independent oracle, no double count, unknowns visible |
| M3 | C#/Rust alignment, parity harness and comparison report (R1) | synthetic end-to-end demo, parity detects intentional defect, overhead measured |
| M4 | graph pruning, regression analysis, what-if simulation (R2) | simulated path switch fixture, coverage, reproducibility |
| M5 | isolated experiments, profiler imports and evidence ledger | approved manifest enforcement, randomized trials, rollback |
| M6 | real migration dogfood and Rust optimization (R3) | owner-supplied authorized source/workload, parity and measured experiment evidence |
| M7 | APIs, SDK polish, scalable storage adapters (R4) | compatibility, security, load, docs and packages |
M0–M3 target 4–8 weeks for experienced owner with coding agents; M4–M6 additional 4–12+ weeks depending on workload and instrumentation complexity. Not a delivery commitment. R1 can ship without proprietary dogfood; M6 cannot pass until owner supplies authorized inputs. Use synthetic first. R4 only if adoption warrants.
