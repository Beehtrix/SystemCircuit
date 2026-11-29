//! Checked integer nanosecond arithmetic helpers.

use crate::ContractError;

/// Computes the non-negative duration in nanoseconds between `start_utc_ns` and `end_utc_ns`.
///
/// Rejects negative durations (`end_utc_ns < start_utc_ns`) and arithmetic overflow.
pub fn checked_duration_ns(start_utc_ns: i64, end_utc_ns: i64) -> Result<u64, ContractError> {
    if end_utc_ns < start_utc_ns {
        return Err(ContractError::Validation(format!(
            "negative duration: end_utc_ns ({end_utc_ns}) < start_utc_ns ({start_utc_ns})"
        )));
    }
    let diff = end_utc_ns.checked_sub(start_utc_ns).ok_or_else(|| {
        ContractError::ArithmeticOverflow(format!(
            "duration overflow computing {end_utc_ns} - {start_utc_ns}"
        ))
    })?;
    u64::try_from(diff).map_err(|_| {
        ContractError::ArithmeticOverflow(format!(
            "failed converting non-negative duration {diff} to u64"
        ))
    })
}

/// Adds two nanosecond durations with overflow checking.
pub fn checked_add_ns(lhs: u64, rhs: u64) -> Result<u64, ContractError> {
    lhs.checked_add(rhs).ok_or_else(|| {
        ContractError::ArithmeticOverflow(format!("nanosecond addition overflow: {lhs} + {rhs}"))
    })
}

/// Subtracts `rhs` from `lhs` in nanoseconds with underflow checking.
pub fn checked_sub_ns(lhs: u64, rhs: u64) -> Result<u64, ContractError> {
    lhs.checked_sub(rhs).ok_or_else(|| {
        ContractError::ArithmeticOverflow(format!(
            "nanosecond subtraction underflow: {lhs} - {rhs}"
        ))
    })
}
