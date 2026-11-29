//! Language-neutral behavioral parity runner and hard gate (B11).
//!
//! Compares HTTP/JSON contract responses across language implementations (e.g. C# baseline vs Rust
//! migration candidate), canonicalizing only explicitly approved nondeterminism such as `order_id`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use systemcircuit_contracts::{ContractError, EvidenceClass, SCHEMA_VERSION_V1};

/// Canonical order response fields strictly verified by [`compare_order_response`].
pub const CANONICAL_ORDER_FIELDS: [&str; 8] = [
    "customer_tier",
    "subtotal_cents",
    "discount_cents",
    "total_cents",
    "status",
    "inventory_reserved",
    "payment_authorized",
    "items",
];

/// Outcome for a single golden parity test vector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParityVectorResult {
    /// Stable identifier of the contract vector.
    pub vector_id: String,
    /// Whether the vector satisfied status and body contract checks.
    pub passed: bool,
    /// Expected HTTP status code.
    pub expected_status: u16,
    /// Observed HTTP status code.
    pub actual_status: u16,
    /// Human-readable contract differences (empty when `passed == true`).
    pub diffs: Vec<String>,
}

/// Aggregated behavioral parity report emitted as an `OBSERVED` evidence artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParityReport {
    /// Contract schema version (`1.0.0`).
    pub schema_version: String,
    /// Logical suite name (e.g. `"order-api-contract.v1"`).
    pub suite_name: String,
    /// Target under test (e.g. `"synthetic-order-rust"`).
    pub target_name: String,
    /// Total number of vectors executed.
    pub total_vectors: usize,
    /// Number of vectors that passed all checks.
    pub passed_vectors: usize,
    /// Number of vectors that failed one or more checks.
    pub failed_vectors: usize,
    /// `true` iff `failed_vectors == 0` and `total_vectors > 0`.
    pub all_passed: bool,
    /// Per-vector detailed results.
    pub results: Vec<ParityVectorResult>,
    /// Evidence classification (always [`EvidenceClass::Observed`] for executed runs).
    pub evidence_class: EvidenceClass,
}

impl ParityReport {
    /// Constructs a [`ParityReport`] from per-vector outcomes, computing aggregate counts.
    pub fn from_results(
        suite_name: impl Into<String>,
        target_name: impl Into<String>,
        results: Vec<ParityVectorResult>,
    ) -> Self {
        let total_vectors = results.len();
        let passed_vectors = results.iter().filter(|r| r.passed).count();
        let failed_vectors = total_vectors.saturating_sub(passed_vectors);
        let all_passed = total_vectors > 0 && failed_vectors == 0;

        Self {
            schema_version: SCHEMA_VERSION_V1.to_owned(),
            suite_name: suite_name.into(),
            target_name: target_name.into(),
            total_vectors,
            passed_vectors,
            failed_vectors,
            all_passed,
            results,
            evidence_class: EvidenceClass::Observed,
        }
    }

    /// Hard behavioral parity gate: fails with [`ContractError::Validation`] if any vector failed
    /// or if the report invariants are violated.
    pub fn enforce_gate(&self) -> Result<(), ContractError> {
        if self.total_vectors == 0 {
            return Err(ContractError::Validation(format!(
                "parity gate failed for '{}' ({}): suite executed 0 vectors",
                self.target_name, self.suite_name
            )));
        }

        if self.passed_vectors + self.failed_vectors != self.total_vectors {
            return Err(ContractError::Validation(format!(
                "parity gate failed for '{}' ({}): inconsistent counts (passed={}, failed={}, total={})",
                self.target_name,
                self.suite_name,
                self.passed_vectors,
                self.failed_vectors,
                self.total_vectors
            )));
        }

        let failing_ids: Vec<&str> = self
            .results
            .iter()
            .filter(|r| !r.passed)
            .map(|r| r.vector_id.as_str())
            .collect();

        if self.failed_vectors > 0 || !self.all_passed || !failing_ids.is_empty() {
            return Err(ContractError::Validation(format!(
                "parity gate failed for '{}' ({}): {}/{} vectors failed [{}]",
                self.target_name,
                self.suite_name,
                self.failed_vectors.max(failing_ids.len()),
                self.total_vectors,
                failing_ids.join(", ")
            )));
        }

        Ok(())
    }
}

/// Language-neutral contract comparator for Order API responses (both order payloads and error
/// responses).
///
/// When `canonicalize_id` is `true`, approved nondeterminism in `order_id` is canonicalized:
/// `actual["order_id"]` must be a non-empty string, and exact string differences against
/// `expected["order_id"]` are ignored.
///
/// Strictly checks `customer_tier`, `subtotal_cents`, `discount_cents`, `total_cents`, `status`,
/// `inventory_reserved`, `payment_authorized`, `items`, and error responses (`error` /
/// `error_contains`).
pub fn compare_order_response(
    expected: &Value,
    actual: &Value,
    canonicalize_id: bool,
) -> Vec<String> {
    let mut diffs = Vec::new();

    let Some(expected_obj) = expected.as_object() else {
        if expected != actual {
            diffs.push(format!(
                "response mismatch: expected {expected}, got {actual}"
            ));
        }
        return diffs;
    };

    let Some(actual_obj) = actual.as_object() else {
        diffs.push(format!("actual response is not a JSON object: {actual}"));
        return diffs;
    };

    // Error response contract comparison.
    if expected_obj.contains_key("error") || expected_obj.contains_key("error_contains") {
        compare_error_response(expected_obj, actual_obj, &mut diffs);
        return diffs;
    }

    // Order response contract comparison.
    if canonicalize_id {
        let valid_id = actual_obj
            .get("order_id")
            .and_then(Value::as_str)
            .is_some_and(|id| !id.trim().is_empty());
        if !valid_id {
            diffs.push(format!(
                "order_id: expected non-empty string, got {:?}",
                actual_obj.get("order_id")
            ));
        }
    } else if expected_obj.get("order_id") != actual_obj.get("order_id") {
        diffs.push(format!(
            "order_id: expected {:?}, got {:?}",
            expected_obj.get("order_id"),
            actual_obj.get("order_id")
        ));
    }

    for field in CANONICAL_ORDER_FIELDS {
        let exp_val = expected_obj.get(field);
        let act_val = actual_obj.get(field);
        if field == "items" {
            compare_items(exp_val, act_val, &mut diffs);
        } else if exp_val != act_val {
            diffs.push(format!(
                "{field}: expected {}, got {}",
                format_opt_value(exp_val),
                format_opt_value(act_val)
            ));
        }
    }

    // Check any additional keys present in `expected` that are outside the canonical set.
    for (key, exp_val) in expected_obj {
        if key == "order_id" || CANONICAL_ORDER_FIELDS.contains(&key.as_str()) {
            continue;
        }
        let act_val = actual_obj.get(key);
        if act_val != Some(exp_val) {
            diffs.push(format!(
                "{key}: expected {exp_val}, got {}",
                format_opt_value(act_val)
            ));
        }
    }

    diffs
}

fn compare_error_response(
    expected_obj: &serde_json::Map<String, Value>,
    actual_obj: &serde_json::Map<String, Value>,
    diffs: &mut Vec<String>,
) {
    let actual_error = actual_obj.get("error").and_then(Value::as_str);

    if let Some(expected_exact) = expected_obj.get("error") {
        if actual_obj.get("error") != Some(expected_exact) {
            diffs.push(format!(
                "error: expected {expected_exact}, got {}",
                format_opt_value(actual_obj.get("error"))
            ));
        }
    }

    if let Some(expected_sub) = expected_obj.get("error_contains").and_then(Value::as_str) {
        match actual_error {
            Some(actual_msg) => {
                if !actual_msg
                    .to_ascii_lowercase()
                    .contains(&expected_sub.to_ascii_lowercase())
                {
                    diffs.push(format!(
                        "error: expected substring '{expected_sub}', got '{actual_msg}'"
                    ));
                }
            }
            None => {
                diffs.push(format!(
                    "error: expected string containing '{expected_sub}', got {}",
                    format_opt_value(actual_obj.get("error"))
                ));
            }
        }
    }
}

fn compare_items(expected: Option<&Value>, actual: Option<&Value>, diffs: &mut Vec<String>) {
    match (
        expected.and_then(Value::as_array),
        actual.and_then(Value::as_array),
    ) {
        (Some(exp_items), Some(act_items)) => {
            if exp_items.len() != act_items.len() {
                diffs.push(format!(
                    "items.len: expected {}, got {}",
                    exp_items.len(),
                    act_items.len()
                ));
            }
            for (idx, (exp_item, act_item)) in exp_items.iter().zip(act_items.iter()).enumerate() {
                if exp_item != act_item {
                    diffs.push(format!("items[{idx}]: expected {exp_item}, got {act_item}"));
                }
            }
        }
        _ => {
            if expected != actual {
                diffs.push(format!(
                    "items: expected {}, got {}",
                    format_opt_value(expected),
                    format_opt_value(actual)
                ));
            }
        }
    }
}

fn format_opt_value(val: Option<&Value>) -> String {
    val.map_or_else(|| "<missing>".to_owned(), ToString::to_string)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn canonicalize_id_ignores_different_order_ids_when_non_empty() {
        let expected = json!({
            "order_id": "ord-000001",
            "customer_tier": "gold",
            "items": [{ "sku": "WIDGET-001", "quantity": 2, "unit_price_cents": 5000 }],
            "subtotal_cents": 10000,
            "discount_cents": 1000,
            "total_cents": 9000,
            "status": "confirmed",
            "inventory_reserved": true,
            "payment_authorized": true
        });
        let actual = json!({
            "order_id": "ord-999999",
            "customer_tier": "gold",
            "items": [{ "sku": "WIDGET-001", "quantity": 2, "unit_price_cents": 5000 }],
            "subtotal_cents": 10000,
            "discount_cents": 1000,
            "total_cents": 9000,
            "status": "confirmed",
            "inventory_reserved": true,
            "payment_authorized": true
        });

        assert_eq!(
            compare_order_response(&expected, &actual, true),
            Vec::<String>::new()
        );
        assert_eq!(compare_order_response(&expected, &actual, false).len(), 1);
    }

    #[test]
    fn detects_discount_and_total_parity_regression() {
        let expected = json!({
            "customer_tier": "gold",
            "items": [{ "sku": "WIDGET-001", "quantity": 2, "unit_price_cents": 5000 }],
            "subtotal_cents": 10000,
            "discount_cents": 1000,
            "total_cents": 9000,
            "status": "confirmed",
            "inventory_reserved": true,
            "payment_authorized": true
        });
        let broken_actual = json!({
            "order_id": "ord-000001",
            "customer_tier": "gold",
            "items": [{ "sku": "WIDGET-001", "quantity": 2, "unit_price_cents": 5000 }],
            "subtotal_cents": 10000,
            "discount_cents": 500,
            "total_cents": 9500,
            "status": "confirmed",
            "inventory_reserved": true,
            "payment_authorized": true
        });

        let diffs = compare_order_response(&expected, &broken_actual, true);
        assert_eq!(diffs.len(), 2);
        assert!(diffs.iter().any(|d| d.contains("discount_cents")));
        assert!(diffs.iter().any(|d| d.contains("total_cents")));
    }

    #[test]
    fn compares_error_responses_exact_and_substring() {
        let expected_exact = json!({ "error": "order not found" });
        let actual_ok = json!({ "error": "order not found" });
        let actual_bad = json!({ "error": "missing" });

        assert_eq!(
            compare_order_response(&expected_exact, &actual_ok, true),
            Vec::<String>::new()
        );
        assert_eq!(
            compare_order_response(&expected_exact, &actual_bad, true).len(),
            1
        );

        let expected_contains = json!({ "error_contains": "payment" });
        let actual_pay = json!({ "error": "Payment authorization declined" });
        assert_eq!(
            compare_order_response(&expected_contains, &actual_pay, true),
            Vec::<String>::new()
        );
        assert_eq!(
            compare_order_response(&expected_contains, &actual_bad, true).len(),
            1
        );
    }

    #[test]
    fn parity_report_enforce_gate_passes_and_fails() {
        let pass_report = ParityReport::from_results(
            "order-api-contract.v1",
            "synthetic-order-rust",
            vec![ParityVectorResult {
                vector_id: "v1".to_owned(),
                passed: true,
                expected_status: 201,
                actual_status: 201,
                diffs: Vec::new(),
            }],
        );
        assert!(pass_report.all_passed);
        assert_eq!(pass_report.evidence_class, EvidenceClass::Observed);
        assert!(pass_report.enforce_gate().is_ok());

        let fail_report = ParityReport::from_results(
            "order-api-contract.v1",
            "synthetic-order-rust-broken",
            vec![
                ParityVectorResult {
                    vector_id: "v1".to_owned(),
                    passed: true,
                    expected_status: 201,
                    actual_status: 201,
                    diffs: Vec::new(),
                },
                ParityVectorResult {
                    vector_id: "v2".to_owned(),
                    passed: false,
                    expected_status: 201,
                    actual_status: 201,
                    diffs: vec!["discount_cents: expected 1200, got 600".to_owned()],
                },
            ],
        );
        assert!(!fail_report.all_passed);
        assert_eq!(fail_report.failed_vectors, 1);
        let err = fail_report.enforce_gate().unwrap_err();
        assert!(matches!(err, ContractError::Validation(_)));
        assert!(err.to_string().contains("v2"));
    }
}
