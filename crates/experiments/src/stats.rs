//! Reusable statistical rigor primitives for M3/M5/M6 benchmarks and experiments.
//!
//! Implements the controls mandated by `benchmarks/METHODOLOGY.md`:
//! - Deterministic seeded PRNG (`SplitMix64`, zero external dependencies)
//! - Randomized interleaved A/B execution schedules to neutralize thermal drift and background noise
//! - Exact integer basis-point percentile computation (`percentile_ns`)
//! - Bootstrap 95% confidence intervals computed over **independent run means** (never treating
//!   correlated requests within a single run as independent samples).

use serde::{Deserialize, Serialize};

/// Experimental arm in a paired A/B comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Arm {
    /// Control / baseline arm (Arm A, e.g. instrumentation disabled or baseline revision).
    Baseline,
    /// Treatment / candidate arm (Arm B, e.g. instrumentation enabled or optimized revision).
    Candidate,
}

/// Deterministic, dependency-free 64-bit `SplitMix64` PRNG for reproducible schedules and
/// bootstrap resampling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    /// Initializes a new `SplitMix64` generator from `seed`.
    pub const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Advances the generator and returns the next pseudorandom `u64`.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Returns a pseudorandom index in `0..upper_bound` using rejection-free modular reduction
    /// suitable for small benchmark repeat counts. Returns `0` when `upper_bound == 0`.
    pub fn next_usize(&mut self, upper_bound: usize) -> usize {
        if upper_bound <= 1 {
            return 0;
        }
        let bound_u64 = u64::try_from(upper_bound).unwrap_or(u64::MAX);
        let idx = self.next_u64() % bound_u64;
        usize::try_from(idx).unwrap_or(0)
    }
}

/// Generates a deterministic, randomized interleaved A/B execution schedule containing exactly
/// `repeats` [`Arm::Baseline`] runs and `repeats` [`Arm::Candidate`] runs (`2 * repeats` total).
///
/// Each paired block `(2*i, 2*i+1)` contains one `Baseline` and one `Candidate` in seeded random
/// order (`AB` or `BA`), neutralizing monotonic thermal drift and background load shifts.
pub fn generate_interleaved_schedule(repeats: usize, seed: u64) -> Vec<Arm> {
    let mut rng = SplitMix64::new(seed);
    let mut schedule = Vec::with_capacity(repeats.saturating_mul(2));
    for _ in 0..repeats {
        if rng.next_u64() & 1 == 0 {
            schedule.push(Arm::Baseline);
            schedule.push(Arm::Candidate);
        } else {
            schedule.push(Arm::Candidate);
            schedule.push(Arm::Baseline);
        }
    }
    schedule
}

/// Computes an exact integer basis-point percentile from a **pre-sorted** slice of nanosecond
/// samples (e.g. `5000` = p50, `9500` = p95, `9900` = p99, `10_000` = max).
///
/// Uses nearest-rank integer arithmetic (`ceil(p_bps * n / 10_000) - 1`) without floating-point
/// rounding or integer overflow. Returns `0` for an empty slice.
pub fn percentile_ns(sorted: &[u64], p_bps: u32) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = percentile_index(sorted.len(), p_bps);
    sorted[idx]
}

/// Computes the integer arithmetic mean of nanosecond samples using `u128` accumulation to prevent
/// overflow. Returns `0` for an empty slice.
pub fn mean_ns(samples: &[u64]) -> u64 {
    if samples.is_empty() {
        return 0;
    }
    let sum: u128 = samples.iter().map(|&v| u128::from(v)).sum();
    let count = u128::try_from(samples.len()).unwrap_or(1);
    u64::try_from(sum / count).unwrap_or(u64::MAX)
}

/// Non-parametric bootstrap 95% confidence interval for the difference in means (`Arm B - Arm A`)
/// over independent benchmark runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BootstrapInterval {
    /// Observed difference `mean(arm_b) - mean(arm_a)` in nanoseconds (positive = B slower than A).
    pub observed_diff_ns: f64,
    /// Lower bound of the 95% bootstrap CI (2.5th percentile) in nanoseconds.
    pub ci_low_ns: f64,
    /// Upper bound of the 95% bootstrap CI (97.5th percentile) in nanoseconds.
    pub ci_high_ns: f64,
    /// Observed relative difference `((mean(arm_b) - mean(arm_a)) / mean(arm_a)) * 100.0`.
    pub relative_diff_pct: f64,
    /// Lower bound of the 95% bootstrap CI as a percentage of `mean(arm_a)`.
    pub relative_ci_low_pct: f64,
    /// Upper bound of the 95% bootstrap CI as a percentage of `mean(arm_a)`.
    pub relative_ci_high_pct: f64,
    /// Number of bootstrap resamples performed.
    pub resamples: usize,
    /// Number of independent runs in Arm A (baseline).
    pub arm_a_runs: usize,
    /// Number of independent runs in Arm B (candidate).
    pub arm_b_runs: usize,
}

/// Computes a deterministic 95% bootstrap confidence interval for `mean(arm_b) - mean(arm_a)` over
/// **independent run means** (never correlated per-request samples from a single run).
#[allow(clippy::similar_names)]
pub fn bootstrap_ci_diff_mean_ns(
    arm_a_run_means: &[u64],
    arm_b_run_means: &[u64],
    resamples: usize,
    seed: u64,
) -> BootstrapInterval {
    let arm_a_runs = arm_a_run_means.len();
    let arm_b_runs = arm_b_run_means.len();

    if arm_a_runs == 0 || arm_b_runs == 0 || resamples == 0 {
        return BootstrapInterval {
            observed_diff_ns: 0.0,
            ci_low_ns: 0.0,
            ci_high_ns: 0.0,
            relative_diff_pct: 0.0,
            relative_ci_low_pct: 0.0,
            relative_ci_high_pct: 0.0,
            resamples,
            arm_a_runs,
            arm_b_runs,
        };
    }

    let mean_a = slice_mean_f64(arm_a_run_means);
    let mean_b = slice_mean_f64(arm_b_run_means);
    let observed_diff_ns = mean_b - mean_a;

    let mut rng = SplitMix64::new(seed);
    let mut diffs = Vec::with_capacity(resamples);
    for _ in 0..resamples {
        let boot_a = resample_mean_f64(arm_a_run_means, &mut rng);
        let boot_b = resample_mean_f64(arm_b_run_means, &mut rng);
        diffs.push(boot_b - boot_a);
    }

    diffs.sort_by(f64::total_cmp);

    let low_idx = percentile_index(diffs.len(), 250);
    let high_idx = percentile_index(diffs.len(), 9_750);
    let ci_low_ns = diffs[low_idx];
    let ci_high_ns = diffs[high_idx];

    let (relative_diff_pct, relative_ci_low_pct, relative_ci_high_pct) = if mean_a > 0.0 {
        (
            (observed_diff_ns / mean_a) * 100.0,
            (ci_low_ns / mean_a) * 100.0,
            (ci_high_ns / mean_a) * 100.0,
        )
    } else {
        (0.0, 0.0, 0.0)
    };

    BootstrapInterval {
        observed_diff_ns,
        ci_low_ns,
        ci_high_ns,
        relative_diff_pct,
        relative_ci_low_pct,
        relative_ci_high_pct,
        resamples,
        arm_a_runs,
        arm_b_runs,
    }
}

fn percentile_index(len: usize, p_bps: u32) -> usize {
    if len <= 1 || p_bps == 0 {
        return 0;
    }
    let clamped = u128::from(p_bps.min(10_000));
    let n = u128::try_from(len).unwrap_or(1);
    let rank = (clamped * n).div_ceil(10_000);
    usize::try_from(rank.saturating_sub(1))
        .unwrap_or(len - 1)
        .min(len - 1)
}

#[allow(clippy::cast_precision_loss)]
fn slice_mean_f64(values: &[u64]) -> f64 {
    let sum: u128 = values.iter().map(|&v| u128::from(v)).sum();
    (sum as f64) / (values.len() as f64)
}

#[allow(clippy::cast_precision_loss)]
fn resample_mean_f64(values: &[u64], rng: &mut SplitMix64) -> f64 {
    let mut sum: u128 = 0;
    for _ in 0..values.len() {
        let idx = rng.next_usize(values.len());
        sum += u128::from(values[idx]);
    }
    (sum as f64) / (values.len() as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interleaved_schedule_is_balanced_and_deterministic() {
        let s1 = generate_interleaved_schedule(7, 0x5EED_CAFE);
        let s2 = generate_interleaved_schedule(7, 0x5EED_CAFE);
        assert_eq!(s1, s2);
        assert_eq!(s1.len(), 14);
        assert_eq!(s1.iter().filter(|&&a| a == Arm::Baseline).count(), 7);
        assert_eq!(s1.iter().filter(|&&a| a == Arm::Candidate).count(), 7);

        for pair in s1.chunks_exact(2) {
            assert_ne!(
                pair[0], pair[1],
                "each paired block must interleave A and B"
            );
        }
    }

    #[test]
    fn percentile_ns_exact_integer_basis_points() {
        assert_eq!(percentile_ns(&[], 5_000), 0);
        let sorted: Vec<u64> = (1..=100).collect();
        assert_eq!(percentile_ns(&sorted, 0), 1);
        assert_eq!(percentile_ns(&sorted, 5_000), 50);
        assert_eq!(percentile_ns(&sorted, 9_500), 95);
        assert_eq!(percentile_ns(&sorted, 9_900), 99);
        assert_eq!(percentile_ns(&sorted, 10_000), 100);
        assert_eq!(percentile_ns(&sorted, 20_000), 100);
    }

    #[test]
    fn bootstrap_ci_captures_positive_shift_deterministically() {
        let arm_a = [100_000, 101_000, 99_000, 100_500, 99_500, 100_200, 99_800];
        let arm_b = [
            110_000, 111_000, 109_000, 110_500, 109_500, 110_200, 109_800,
        ];

        let ci1 = bootstrap_ci_diff_mean_ns(&arm_a, &arm_b, 2_000, 42);
        let ci2 = bootstrap_ci_diff_mean_ns(&arm_a, &arm_b, 2_000, 42);
        assert_eq!(ci1, ci2);
        assert!((ci1.observed_diff_ns - 10_000.0).abs() < 1e-6);
        assert!((ci1.relative_diff_pct - 10.0).abs() < 1e-6);
        assert!(ci1.ci_low_ns > 8_000.0);
        assert!(ci1.ci_high_ns < 12_000.0);
        assert!(ci1.ci_low_ns <= ci1.observed_diff_ns);
        assert!(ci1.observed_diff_ns <= ci1.ci_high_ns);
    }
}
