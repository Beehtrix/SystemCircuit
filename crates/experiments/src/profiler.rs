//! Folded-stack profiler import adapter (B17).
//!
//! Parses standard `flamegraph-rs` / `perf` / `pprof` folded-stack text payloads (`a;b;c 42`)
//! into deterministic, content-hashed [`ProfileSummary`] artifacts labeled
//! [`EvidenceClass::Observed`].

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use systemcircuit_contracts::{sha256_hex, ContractError, EvidenceClass, SCHEMA_VERSION_V1};

/// Aggregated sample statistics for a single profiler stack frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileFrameSummary {
    /// Symbol / frame name as reported in the folded stack.
    pub frame: String,
    /// Number of samples where this frame appeared as the leaf (on-CPU / self) frame.
    pub self_samples: u64,
    /// Number of samples where this frame appeared anywhere in the stack (deduplicated per stack).
    pub inclusive_samples: u64,
    /// Share of `self_samples` relative to `total_samples` in integer basis points (`0..=10_000`).
    pub self_share_bps: u32,
}

/// Deterministic summary of an imported folded-stack profiler payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileSummary {
    /// Contract schema version (`1.0.0`).
    pub schema_version: String,
    /// Lowercase SHA-256 hex digest of the raw input bytes.
    pub input_sha256: String,
    /// Total sample count across all parsed stacks.
    pub total_samples: u64,
    /// Number of distinct folded stack traces observed.
    pub unique_stacks: usize,
    /// Per-frame summaries deterministically sorted by `(desc self_samples, asc frame)`.
    pub top_frames: Vec<ProfileFrameSummary>,
    /// Epistemic provenance (always [`EvidenceClass::Observed`]).
    pub evidence_class: EvidenceClass,
    /// Methodological caveat on interpreting statistical profiler samples.
    pub caveat: String,
}

/// Parses a folded-stack profile (`frame1;frame2;frame3 <sample_count>`) into a deterministic
/// [`ProfileSummary`].
///
/// Rejects invalid UTF-8, line counts exceeding `max_lines`, malformed lines, empty frame names,
/// zero sample counts, arithmetic overflow, and inputs containing zero samples.
pub fn parse_folded_stacks(
    input: &[u8],
    max_lines: usize,
) -> Result<ProfileSummary, ContractError> {
    if max_lines == 0 {
        return Err(ContractError::LimitExceeded(
            "max_lines must be greater than zero".to_owned(),
        ));
    }

    let text = std::str::from_utf8(input).map_err(|err| {
        ContractError::Validation(format!("folded stack input is not valid UTF-8: {err}"))
    })?;

    let input_sha256 = sha256_hex(input);
    let mut total_samples: u64 = 0;
    let mut unique_stacks: BTreeSet<String> = BTreeSet::new();
    let mut self_counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut inclusive_counts: BTreeMap<String, u64> = BTreeMap::new();

    for (line_idx, raw_line) in text.lines().enumerate() {
        let line_no = line_idx + 1;
        if line_no > max_lines {
            return Err(ContractError::LimitExceeded(format!(
                "folded stack input exceeds max_lines limit ({max_lines})"
            )));
        }

        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        let (stack, frames, count) = parse_folded_line(line, line_no)?;

        total_samples = total_samples.checked_add(count).ok_or_else(|| {
            ContractError::ArithmeticOverflow(format!(
                "total_samples overflowed u64 at line {line_no}"
            ))
        })?;

        unique_stacks.insert(stack.to_owned());

        // Leaf frame accumulates self_samples.
        if let Some(&leaf) = frames.last() {
            let entry = self_counts.entry(leaf.to_owned()).or_insert(0);
            *entry = entry.checked_add(count).ok_or_else(|| {
                ContractError::ArithmeticOverflow(format!(
                    "self_samples overflowed u64 for frame '{leaf}' at line {line_no}"
                ))
            })?;
        }

        // Deduplicate frames within a single stack to avoid double-counting recursive calls.
        let mut seen_in_stack: BTreeSet<&str> = BTreeSet::new();
        for frame in frames {
            if seen_in_stack.insert(frame) {
                let entry = inclusive_counts.entry(frame.to_owned()).or_insert(0);
                *entry = entry.checked_add(count).ok_or_else(|| {
                    ContractError::ArithmeticOverflow(format!(
                        "inclusive_samples overflowed u64 for frame '{frame}' at line {line_no}"
                    ))
                })?;
            }
        }
    }

    if total_samples == 0 {
        return Err(ContractError::Validation(
            "folded stack input contains zero samples".to_owned(),
        ));
    }

    let mut top_frames: Vec<ProfileFrameSummary> = inclusive_counts
        .into_iter()
        .map(|(frame, inclusive_samples)| {
            let self_samples = self_counts.get(&frame).copied().unwrap_or(0);
            let share_u128 = (u128::from(self_samples) * 10_000) / u128::from(total_samples);
            let self_share_bps = u32::try_from(share_u128).unwrap_or(10_000);
            ProfileFrameSummary {
                frame,
                self_samples,
                inclusive_samples,
                self_share_bps,
            }
        })
        .collect();

    top_frames.sort_by(|a, b| {
        b.self_samples
            .cmp(&a.self_samples)
            .then_with(|| a.frame.cmp(&b.frame))
    });

    Ok(ProfileSummary {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        input_sha256,
        total_samples,
        unique_stacks: unique_stacks.len(),
        top_frames,
        evidence_class: EvidenceClass::Observed,
        caveat: "Sampling profiler counts are statistical observations, not exact wall-clock causality; correlate with execution graph critical paths before optimizing.".to_owned(),
    })
}

fn parse_folded_line(line: &str, line_no: usize) -> Result<(&str, Vec<&str>, u64), ContractError> {
    let (stack_part, count_part) = line.rsplit_once(' ').ok_or_else(|| {
        ContractError::Validation(format!(
            "malformed folded stack at line {line_no}: expected '<frames> <count>'"
        ))
    })?;

    let stack = stack_part.trim();
    if stack.is_empty() {
        return Err(ContractError::Validation(format!(
            "malformed folded stack at line {line_no}: empty stack trace"
        )));
    }

    let count: u64 = count_part.trim().parse().map_err(|err| {
        ContractError::Validation(format!(
            "malformed sample count at line {line_no} ('{count_part}'): {err}"
        ))
    })?;

    if count == 0 {
        return Err(ContractError::Validation(format!(
            "invalid sample count 0 at line {line_no}: sample count must be positive"
        )));
    }

    let frames: Vec<&str> = stack.split(';').collect();
    if frames.iter().any(|f| f.trim().is_empty()) {
        return Err(ContractError::Validation(format!(
            "malformed folded stack at line {line_no}: empty frame segment in '{stack}'"
        )));
    }

    Ok((stack, frames, count))
}
