//! Isolated experiment orchestration, behavioral parity runner (B11), and statistical rigor
//! primitives (B13 / M5 / M6).
//!
//! Read-only by default; execution is denied unless an approved manifest matches policy.

#![forbid(unsafe_code)]

pub mod parity;
pub mod stats;

pub use parity::{
    compare_order_response, ParityReport, ParityVectorResult, CANONICAL_ORDER_FIELDS,
};
pub use stats::{
    bootstrap_ci_diff_mean_ns, generate_interleaved_schedule, mean_ns, percentile_ns, Arm,
    BootstrapInterval, SplitMix64,
};
pub use systemcircuit_contracts::{ContractError, EvidenceClass};
