//! Checked timestamp, duration, and JSON attribute extraction helpers for vendor telemetry adapters.

use std::collections::BTreeMap;

use systemcircuit_contracts::ContractError;

use crate::policy::IngestLimits;

/// Nanoseconds per second.
pub(crate) const NS_PER_SEC: i64 = 1_000_000_000;
/// Nanoseconds per millisecond.
pub(crate) const NS_PER_MS: i64 = 1_000_000;
/// Largest `f64` value strictly representable within `i64::MAX`.
pub(crate) const MAX_SAFE_I64_NS_F64: f64 = 9_223_372_036_854_774_784.0;
/// Smallest `f64` value representable within `i64::MIN`.
pub(crate) const MIN_SAFE_I64_NS_F64: f64 = -9_223_372_036_854_775_808.0;

/// Returns `true` when an optional parent span ID is absent, empty, or all-zero.
pub(crate) fn is_root_parent(parent: Option<&str>) -> bool {
    match parent {
        None => true,
        Some(p) => p.is_empty() || p.bytes().all(|b| b == b'0'),
    }
}

/// Computes `start_utc_ns + duration_ns` using checked `i64` arithmetic.
pub(crate) fn checked_end_ns(start_utc_ns: i64, duration_ns: u64) -> Result<i64, ContractError> {
    let dur_i64 = i64::try_from(duration_ns).map_err(|_| {
        ContractError::ArithmeticOverflow(format!("duration_ns ({duration_ns}) exceeds i64::MAX"))
    })?;
    start_utc_ns.checked_add(dur_i64).ok_or_else(|| {
        ContractError::ArithmeticOverflow(format!(
            "end timestamp overflow: {start_utc_ns} + {dur_i64}"
        ))
    })
}

/// Converts a non-negative finite millisecond value into integer nanoseconds.
pub(crate) fn ms_f64_to_ns(ms: f64, field: &str) -> Result<u64, ContractError> {
    if !ms.is_finite() || ms < 0.0 {
        return Err(ContractError::Validation(format!(
            "invalid negative or non-finite {field}: {ms}"
        )));
    }
    let ns = (ms * 1_000_000.0).round();
    if !ns.is_finite() || ns < 0.0 || ns > MAX_SAFE_I64_NS_F64 {
        return Err(ContractError::ArithmeticOverflow(format!(
            "{field} ({ms} ms) overflows nanosecond range"
        )));
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Ok(ns as u64)
}

/// Converts a non-negative finite microsecond value into integer nanoseconds.
pub(crate) fn us_f64_to_ns(us: f64, field: &str) -> Result<u64, ContractError> {
    if !us.is_finite() || us < 0.0 {
        return Err(ContractError::Validation(format!(
            "invalid negative or non-finite {field}: {us}"
        )));
    }
    let ns = (us * 1_000.0).round();
    if !ns.is_finite() || ns < 0.0 || ns > MAX_SAFE_I64_NS_F64 {
        return Err(ContractError::ArithmeticOverflow(format!(
            "{field} ({us} us) overflows nanosecond range"
        )));
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Ok(ns as u64)
}

/// Parses a JSON value representing milliseconds (number or numeric string) into nanoseconds.
pub(crate) fn parse_ms_value_to_ns(
    value: &serde_json::Value,
    field: &str,
) -> Result<u64, ContractError> {
    match value {
        serde_json::Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                u.checked_mul(1_000_000).ok_or_else(|| {
                    ContractError::ArithmeticOverflow(format!("{field} ({u} ms) overflows u64"))
                })
            } else if let Some(i) = n.as_i64() {
                if i < 0 {
                    return Err(ContractError::Validation(format!("negative {field}: {i}")));
                }
                u64::try_from(i)
                    .ok()
                    .and_then(|u| u.checked_mul(1_000_000))
                    .ok_or_else(|| {
                        ContractError::ArithmeticOverflow(format!("{field} ({i} ms) overflows u64"))
                    })
            } else if let Some(f) = n.as_f64() {
                ms_f64_to_ns(f, field)
            } else {
                Err(ContractError::Validation(format!("invalid {field}")))
            }
        }
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            if let Ok(u) = trimmed.parse::<u64>() {
                u.checked_mul(1_000_000).ok_or_else(|| {
                    ContractError::ArithmeticOverflow(format!("{field} ({u} ms) overflows u64"))
                })
            } else if let Ok(f) = trimmed.parse::<f64>() {
                ms_f64_to_ns(f, field)
            } else {
                Err(ContractError::Validation(format!(
                    "invalid {field} value '{s}'"
                )))
            }
        }
        _ => Err(ContractError::Validation(format!(
            "invalid {field} type; expected number or numeric string"
        ))),
    }
}

/// Parses an RFC 3339 / ISO-8601 UTC (or offset) timestamp string into UTC nanoseconds since epoch.
///
/// Supports `YYYY-MM-DDTHH:MM:SS[.fffffffff](Z|+HH:MM|-HH:MM|+HHMM|-HHMM)`.
pub(crate) fn parse_rfc3339_ns(input: &str, field: &str) -> Result<i64, ContractError> {
    let s = input.trim();
    let bytes = s.as_bytes();
    if bytes.len() < 20 {
        return Err(ContractError::Validation(format!(
            "invalid {field} RFC 3339 timestamp '{input}'"
        )));
    }

    let year = parse_digits_i64(s.get(0..4), field, input)?;
    expect_byte(bytes, 4, b'-', field, input)?;
    let month = parse_digits_u32(s.get(5..7), field, input)?;
    expect_byte(bytes, 7, b'-', field, input)?;
    let day = parse_digits_u32(s.get(8..10), field, input)?;

    let sep = bytes[10];
    if sep != b'T' && sep != b't' && sep != b' ' {
        return Err(ContractError::Validation(format!(
            "invalid {field} RFC 3339 separator in '{input}'"
        )));
    }

    let hour = parse_digits_u32(s.get(11..13), field, input)?;
    expect_byte(bytes, 13, b':', field, input)?;
    let minute = parse_digits_u32(s.get(14..16), field, input)?;
    expect_byte(bytes, 16, b':', field, input)?;
    let second = parse_digits_u32(s.get(17..19), field, input)?;

    if !(1..=12).contains(&month) {
        return Err(ContractError::Validation(format!(
            "invalid month in {field} '{input}'"
        )));
    }
    let max_day = days_in_month(year, month);
    if day < 1 || day > max_day {
        return Err(ContractError::Validation(format!(
            "invalid day in {field} '{input}'"
        )));
    }
    if hour > 23 || minute > 59 || second > 60 {
        return Err(ContractError::Validation(format!(
            "invalid time component in {field} '{input}'"
        )));
    }

    let mut pos = 19;
    let mut nanos: i64 = 0;

    if pos < bytes.len() && bytes[pos] == b'.' {
        pos += 1;
        let frac_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        let frac_len = pos - frac_start;
        if frac_len == 0 {
            return Err(ContractError::Validation(format!(
                "empty fractional seconds in {field} '{input}'"
            )));
        }
        let frac_str = &s[frac_start..pos];
        let mut scale: i64 = 100_000_000;
        for ch in frac_str.bytes().take(9) {
            nanos += i64::from(ch - b'0') * scale;
            scale /= 10;
        }
    }

    let tz_offset_secs = parse_tz_offset_secs(&s[pos..], field, input)?;

    let days = days_from_civil(year, month, day);
    let secs_of_day = i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second.min(59));
    let epoch_secs = days
        .checked_mul(86_400)
        .and_then(|d| d.checked_add(secs_of_day))
        .and_then(|s| s.checked_sub(tz_offset_secs))
        .ok_or_else(|| {
            ContractError::ArithmeticOverflow(format!("{field} timestamp '{input}' overflows i64"))
        })?;

    epoch_secs
        .checked_mul(NS_PER_SEC)
        .and_then(|ns| ns.checked_add(nanos))
        .ok_or_else(|| {
            ContractError::ArithmeticOverflow(format!(
                "{field} nanosecond timestamp '{input}' overflows i64"
            ))
        })
}

fn parse_tz_offset_secs(tz_part: &str, field: &str, input: &str) -> Result<i64, ContractError> {
    if tz_part.eq_ignore_ascii_case("Z") {
        return Ok(0);
    }
    if !tz_part.starts_with('+') && !tz_part.starts_with('-') {
        return Err(ContractError::Validation(format!(
            "missing timezone designator in {field} '{input}'"
        )));
    }
    let sign: i64 = if tz_part.starts_with('+') { 1 } else { -1 };
    let rest = &tz_part[1..];
    let (tz_h, tz_m) = if rest.len() == 5 && rest.as_bytes()[2] == b':' {
        (
            parse_digits_u32(rest.get(0..2), field, input)?,
            parse_digits_u32(rest.get(3..5), field, input)?,
        )
    } else if rest.len() == 4 {
        (
            parse_digits_u32(rest.get(0..2), field, input)?,
            parse_digits_u32(rest.get(2..4), field, input)?,
        )
    } else {
        return Err(ContractError::Validation(format!(
            "invalid timezone offset in {field} '{input}'"
        )));
    };
    if tz_h > 23 || tz_m > 59 {
        return Err(ContractError::Validation(format!(
            "out-of-range timezone offset in {field} '{input}'"
        )));
    }
    Ok(sign * (i64::from(tz_h) * 3_600 + i64::from(tz_m) * 60))
}

/// Parses a Kusto / Application Insights duration: numeric milliseconds OR `"[d.]HH:MM:SS[.fffffff]"`.
pub(crate) fn parse_kusto_duration_ns(
    value: &serde_json::Value,
    field: &str,
) -> Result<u64, ContractError> {
    match value {
        serde_json::Value::Number(_) => parse_ms_value_to_ns(value, field),
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.contains(':') {
                parse_timespan_ns(trimmed, field)
            } else {
                parse_ms_value_to_ns(value, field)
            }
        }
        _ => Err(ContractError::Validation(format!(
            "invalid {field} duration value"
        ))),
    }
}

/// Parses a .NET / KQL timespan string `"[d.]HH:MM:SS[.fffffff]"` into nanoseconds.
fn parse_timespan_ns(s: &str, field: &str) -> Result<u64, ContractError> {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() != 3 {
        return Err(ContractError::Validation(format!(
            "invalid {field} timespan '{s}'"
        )));
    }

    let (days, hours) = if let Some((d_str, h_str)) = parts[0].split_once('.') {
        (
            d_str
                .parse::<u64>()
                .map_err(|_| ContractError::Validation(format!("invalid days in {field} '{s}'")))?,
            h_str.parse::<u64>().map_err(|_| {
                ContractError::Validation(format!("invalid hours in {field} '{s}'"))
            })?,
        )
    } else {
        (
            0u64,
            parts[0].parse::<u64>().map_err(|_| {
                ContractError::Validation(format!("invalid hours in {field} '{s}'"))
            })?,
        )
    };

    let minutes = parts[1]
        .parse::<u64>()
        .map_err(|_| ContractError::Validation(format!("invalid minutes in {field} '{s}'")))?;

    let (seconds, nanos) = if let Some((sec_str, frac_str)) = parts[2].split_once('.') {
        let sec = sec_str
            .parse::<u64>()
            .map_err(|_| ContractError::Validation(format!("invalid seconds in {field} '{s}'")))?;
        if frac_str.is_empty() || !frac_str.bytes().all(|b| b.is_ascii_digit()) {
            return Err(ContractError::Validation(format!(
                "invalid fractional seconds in {field} '{s}'"
            )));
        }
        let mut frac_ns: u64 = 0;
        let mut scale: u64 = 100_000_000;
        for ch in frac_str.bytes().take(9) {
            frac_ns += u64::from(ch - b'0') * scale;
            scale /= 10;
        }
        (sec, frac_ns)
    } else {
        (
            parts[2].parse::<u64>().map_err(|_| {
                ContractError::Validation(format!("invalid seconds in {field} '{s}'"))
            })?,
            0u64,
        )
    };

    let total_secs = days
        .checked_mul(86_400)
        .and_then(|v| v.checked_add(hours.checked_mul(3_600)?))
        .and_then(|v| v.checked_add(minutes.checked_mul(60)?))
        .and_then(|v| v.checked_add(seconds))
        .ok_or_else(|| {
            ContractError::ArithmeticOverflow(format!("{field} timespan '{s}' overflows"))
        })?;

    total_secs
        .checked_mul(1_000_000_000)
        .and_then(|v| v.checked_add(nanos))
        .ok_or_else(|| {
            ContractError::ArithmeticOverflow(format!("{field} timespan '{s}' overflows ns"))
        })
}

/// Extracts scalar string/number/bool entries from a JSON object into a `BTreeMap<String, String>`,
/// enforcing `max_attributes_per_span` and `max_attr_value_len`.
pub(crate) fn json_object_to_attributes(
    obj: &serde_json::Map<String, serde_json::Value>,
    limits: &IngestLimits,
    context: &str,
) -> Result<BTreeMap<String, String>, ContractError> {
    if obj.len() > limits.max_attributes_per_span {
        return Err(ContractError::LimitExceeded(format!(
            "{context} attribute count ({}) exceeds max_attributes_per_span ({})",
            obj.len(),
            limits.max_attributes_per_span
        )));
    }

    let mut attrs = BTreeMap::new();
    for (key, value) in obj {
        if key.is_empty() {
            continue;
        }
        let Some(str_val) = json_scalar_to_string(value, key)? else {
            continue;
        };
        if str_val.len() > limits.max_attr_value_len {
            return Err(ContractError::LimitExceeded(format!(
                "{context} attribute '{key}' value length ({} bytes) exceeds max_attr_value_len ({})",
                str_val.len(),
                limits.max_attr_value_len
            )));
        }
        attrs.insert(key.clone(), str_val);
    }

    Ok(attrs)
}

/// Converts a JSON scalar (`String`, `Number`, `Bool`) to a string; returns `Ok(None)` for `Null`,
/// arrays, or nested objects.
pub(crate) fn json_scalar_to_string(
    value: &serde_json::Value,
    key: &str,
) -> Result<Option<String>, ContractError> {
    match value {
        serde_json::Value::String(s) => Ok(Some(s.clone())),
        serde_json::Value::Bool(b) => Ok(Some(b.to_string())),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(Some(i.to_string()))
            } else if let Some(u) = n.as_u64() {
                Ok(Some(u.to_string()))
            } else if let Some(f) = n.as_f64() {
                if !f.is_finite() {
                    return Err(ContractError::Validation(format!(
                        "non-finite numeric attribute '{key}'"
                    )));
                }
                Ok(Some(f.to_string()))
            } else {
                Ok(None)
            }
        }
        serde_json::Value::Null | serde_json::Value::Array(_) | serde_json::Value::Object(_) => {
            Ok(None)
        }
    }
}

/// Converts a flexible JSON ID (string or integer) into a string.
pub(crate) fn json_id_to_string(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                Some(u.to_string())
            } else {
                n.as_i64().map(|i| i.to_string())
            }
        }
        _ => None,
    }
}

fn expect_byte(
    bytes: &[u8],
    idx: usize,
    expected: u8,
    field: &str,
    input: &str,
) -> Result<(), ContractError> {
    if bytes.get(idx).copied() != Some(expected) {
        return Err(ContractError::Validation(format!(
            "invalid {field} RFC 3339 timestamp '{input}'"
        )));
    }
    Ok(())
}

fn parse_digits_i64(slice: Option<&str>, field: &str, input: &str) -> Result<i64, ContractError> {
    let s = slice.ok_or_else(|| {
        ContractError::Validation(format!("invalid {field} RFC 3339 timestamp '{input}'"))
    })?;
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ContractError::Validation(format!(
            "invalid {field} RFC 3339 timestamp '{input}'"
        )));
    }
    s.parse::<i64>().map_err(|_| {
        ContractError::Validation(format!("invalid {field} RFC 3339 timestamp '{input}'"))
    })
}

fn parse_digits_u32(slice: Option<&str>, field: &str, input: &str) -> Result<u32, ContractError> {
    let s = slice.ok_or_else(|| {
        ContractError::Validation(format!("invalid {field} RFC 3339 timestamp '{input}'"))
    })?;
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ContractError::Validation(format!(
            "invalid {field} RFC 3339 timestamp '{input}'"
        )));
    }
    s.parse::<u32>().map_err(|_| {
        ContractError::Validation(format!("invalid {field} RFC 3339 timestamp '{input}'"))
    })
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Howard Hinnant's civil-from-days inverse: days since Unix epoch (1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
