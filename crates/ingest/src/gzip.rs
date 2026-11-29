//! Streaming bounded gzip decompression with compression-ratio cap.
//!
//! Protects ingestion against gzip bombs by bounding decompressed output to
//! `min(max_payload_bytes, input.len().saturating_mul(max_decompress_ratio))` bytes
//! while streaming, preventing unbounded memory allocation before rejection.

use std::borrow::Cow;
use std::io::Read;

use flate2::read::MultiGzDecoder;
use systemcircuit_contracts::ContractError;

/// Standard RFC 1952 gzip magic header bytes.
const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];

/// Returns `true` if `input` starts with the standard gzip magic header (`[0x1f, 0x8b]`).
pub(crate) fn is_gzip(input: &[u8]) -> bool {
    input.len() >= 2 && input[..2] == GZIP_MAGIC
}

/// Decompresses `input` if it begins with gzip magic bytes, enforcing both absolute size and
/// decompression-ratio caps during streaming decompression.
///
/// If `input` does not start with gzip magic bytes, returns `Cow::Borrowed(input)` without
/// copying.
pub(crate) fn maybe_gunzip(
    input: &[u8],
    max_payload_bytes: usize,
    max_decompress_ratio: usize,
) -> Result<Cow<'_, [u8]>, ContractError> {
    if !is_gzip(input) {
        return Ok(Cow::Borrowed(input));
    }

    let ratio_cap = input.len().saturating_mul(max_decompress_ratio);
    let max_output_bytes = max_payload_bytes.min(ratio_cap);
    let read_limit = u64::try_from(max_output_bytes.saturating_add(1)).unwrap_or(u64::MAX);

    let decoder = MultiGzDecoder::new(input);
    let mut limited = decoder.take(read_limit);
    let mut output = Vec::new();
    limited
        .read_to_end(&mut output)
        .map_err(|err| ContractError::Serialization(format!("invalid gzip OTLP payload: {err}")))?;

    if output.len() > max_output_bytes {
        return Err(ContractError::LimitExceeded(
            "decompressed payload exceeds size or compression-ratio limit".to_owned(),
        ));
    }

    Ok(Cow::Owned(output))
}
