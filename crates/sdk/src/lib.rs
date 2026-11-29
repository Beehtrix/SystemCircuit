//! Optional Rust canonical operation ID and outcome annotation helpers built on `tracing`.
//!
//! Designed to complement existing `tracing` + `tracing-opentelemetry` instrumentation without
//! replacing it. Enforces `SECURITY.md` sensitive-key rejection via
//! [`systemcircuit_contracts::is_sensitive_key`] so credentials, tokens, cookies, and request
//! payloads cannot be attached as operation annotations.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use systemcircuit_contracts::{is_sensitive_key, ContractError, SCHEMA_VERSION_V1};
use tracing::Span;

/// Canonical OpenTelemetry / `tracing` attribute key for business operation identity.
pub const ATTR_OPERATION_ID: &str = "systemcircuit.operation.id";

/// Canonical attribute key for scenario identifier.
pub const ATTR_SCENARIO_ID: &str = "systemcircuit.scenario.id";

/// Canonical attribute key for experiment arm (`baseline` or `candidate`).
pub const ATTR_EXPERIMENT_ARM: &str = "systemcircuit.experiment.arm";

/// Canonical attribute key for causal edge kind metadata.
pub const ATTR_EDGE_KIND: &str = "systemcircuit.edge.kind";

/// Canonical attribute key for the SystemCircuit contract schema version.
pub const ATTR_SCHEMA_VERSION: &str = "systemcircuit.schema.version";

/// Safe builder for canonical SystemCircuit operation metadata attached to `tracing` spans.
///
/// Rejects sensitive keys (such as `authorization`, `password`, `token`, `cookie`, `secret`,
/// `connection_string`, `user_id`, `body`, and `payload`) via [`is_sensitive_key`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationAnnotation {
    operation_id: String,
    scenario_id: Option<String>,
    experiment_arm: Option<String>,
    edge_kind: Option<String>,
    extra_tags: BTreeMap<String, String>,
}

impl OperationAnnotation {
    /// Creates a new [`OperationAnnotation`] with the given canonical `operation_id`.
    pub fn new(operation_id: impl Into<String>) -> Self {
        Self {
            operation_id: operation_id.into(),
            scenario_id: None,
            experiment_arm: None,
            edge_kind: None,
            extra_tags: BTreeMap::new(),
        }
    }

    /// Attaches a canonical `systemcircuit.scenario.id` value.
    #[must_use]
    pub fn with_scenario(mut self, scenario_id: impl Into<String>) -> Self {
        self.scenario_id = Some(scenario_id.into());
        self
    }

    /// Attaches a canonical `systemcircuit.experiment.arm` value.
    #[must_use]
    pub fn with_experiment_arm(mut self, experiment_arm: impl Into<String>) -> Self {
        self.experiment_arm = Some(experiment_arm.into());
        self
    }

    /// Attaches a canonical `systemcircuit.edge.kind` value.
    #[must_use]
    pub fn with_edge_kind(mut self, edge_kind: impl Into<String>) -> Self {
        self.edge_kind = Some(edge_kind.into());
        self
    }

    /// Attempts to attach an additional tag after enforcing sensitive-key blocking.
    ///
    /// Returns [`ContractError::Validation`] if `key` is empty or matches any blocked sensitive
    /// key token in [`systemcircuit_contracts::BLOCKED_SENSITIVE_KEYS`].
    pub fn try_add_tag(
        mut self,
        key: impl Into<String>,
        value: impl Into<String>,
    ) -> Result<Self, ContractError> {
        let key = key.into();
        if key.trim().is_empty() {
            return Err(ContractError::Validation(
                "annotation tag key must not be empty".to_owned(),
            ));
        }
        if is_sensitive_key(&key) {
            return Err(ContractError::Validation(format!(
                "refusing to attach sensitive telemetry attribute key '{key}'"
            )));
        }
        self.extra_tags.insert(key, value.into());
        Ok(self)
    }

    /// Returns the canonical business operation identifier.
    pub fn operation_id(&self) -> &str {
        &self.operation_id
    }

    /// Returns the optional scenario identifier.
    pub fn scenario_id(&self) -> Option<&str> {
        self.scenario_id.as_deref()
    }

    /// Returns the optional experiment arm identifier.
    pub fn experiment_arm(&self) -> Option<&str> {
        self.experiment_arm.as_deref()
    }

    /// Returns the optional edge kind metadata.
    pub fn edge_kind(&self) -> Option<&str> {
        self.edge_kind.as_deref()
    }

    /// Returns the validated extra tags in deterministic key order.
    pub fn extra_tags(&self) -> &BTreeMap<String, String> {
        &self.extra_tags
    }

    /// Materializes all canonical and extra attributes into a deterministic [`BTreeMap`].
    pub fn to_attributes(&self) -> BTreeMap<String, String> {
        let mut attrs = self.extra_tags.clone();
        attrs.insert(ATTR_OPERATION_ID.to_owned(), self.operation_id.clone());
        attrs.insert(ATTR_SCHEMA_VERSION.to_owned(), SCHEMA_VERSION_V1.to_owned());
        if let Some(scenario_id) = &self.scenario_id {
            attrs.insert(ATTR_SCENARIO_ID.to_owned(), scenario_id.clone());
        }
        if let Some(arm) = &self.experiment_arm {
            attrs.insert(ATTR_EXPERIMENT_ARM.to_owned(), arm.clone());
        }
        if let Some(edge_kind) = &self.edge_kind {
            attrs.insert(ATTR_EDGE_KIND.to_owned(), edge_kind.clone());
        }
        attrs
    }
}

/// Creates a `tracing::Span` annotated with SystemCircuit canonical attributes.
///
/// The span records `operation.name` along with `systemcircuit.operation.id`,
/// `systemcircuit.schema.version`, and any configured scenario, experiment arm, or edge kind.
pub fn operation_span(name: &str, annotation: &OperationAnnotation) -> Span {
    tracing::info_span!(
        "systemcircuit.operation",
        operation.name = name,
        "systemcircuit.operation.id" = %annotation.operation_id,
        "systemcircuit.scenario.id" = annotation.scenario_id.as_deref(),
        "systemcircuit.experiment.arm" = annotation.experiment_arm.as_deref(),
        "systemcircuit.edge.kind" = annotation.edge_kind.as_deref(),
        "systemcircuit.schema.version" = SCHEMA_VERSION_V1,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Event, Metadata, Subscriber};

    use super::*;

    #[derive(Default)]
    struct FieldRecorder {
        fields: BTreeMap<String, String>,
    }

    impl Visit for FieldRecorder {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.fields
                .insert(field.name().to_owned(), format!("{value:?}"));
        }

        fn record_str(&mut self, field: &Field, value: &str) {
            self.fields
                .insert(field.name().to_owned(), value.to_owned());
        }
    }

    struct CaptureSubscriber {
        captured: Arc<Mutex<Vec<BTreeMap<String, String>>>>,
    }

    impl Subscriber for CaptureSubscriber {
        fn enabled(&self, _metadata: &Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, span: &Attributes<'_>) -> Id {
            let mut recorder = FieldRecorder::default();
            span.record(&mut recorder);
            if let Ok(mut guard) = self.captured.lock() {
                guard.push(recorder.fields);
            }
            Id::from_u64(1)
        }

        fn record(&self, _span: &Id, _values: &Record<'_>) {}
        fn record_follows_from(&self, _span: &Id, _follows: &Id) {}
        fn event(&self, _event: &Event<'_>) {}
        fn enter(&self, _span: &Id) {}
        fn exit(&self, _span: &Id) {}
    }

    #[test]
    fn canonical_constants_match_contract() {
        assert_eq!(ATTR_OPERATION_ID, "systemcircuit.operation.id");
        assert_eq!(ATTR_SCENARIO_ID, "systemcircuit.scenario.id");
        assert_eq!(ATTR_EXPERIMENT_ARM, "systemcircuit.experiment.arm");
        assert_eq!(ATTR_EDGE_KIND, "systemcircuit.edge.kind");
        assert_eq!(ATTR_SCHEMA_VERSION, "systemcircuit.schema.version");
    }

    #[test]
    fn builder_records_canonical_and_safe_tags() {
        let annotation = OperationAnnotation::new("order.inventory")
            .with_scenario("checkout-peak")
            .with_experiment_arm("candidate")
            .with_edge_kind("calls")
            .try_add_tag("http.request.method", "POST")
            .expect("safe tag should be accepted")
            .try_add_tag("retry.attempt", "1")
            .expect("safe tag should be accepted");

        assert_eq!(annotation.operation_id(), "order.inventory");
        assert_eq!(annotation.scenario_id(), Some("checkout-peak"));
        assert_eq!(annotation.experiment_arm(), Some("candidate"));
        assert_eq!(annotation.edge_kind(), Some("calls"));

        let attrs = annotation.to_attributes();
        assert_eq!(
            attrs.get(ATTR_OPERATION_ID).map(String::as_str),
            Some("order.inventory")
        );
        assert_eq!(
            attrs.get(ATTR_SCENARIO_ID).map(String::as_str),
            Some("checkout-peak")
        );
        assert_eq!(
            attrs.get(ATTR_EXPERIMENT_ARM).map(String::as_str),
            Some("candidate")
        );
        assert_eq!(attrs.get(ATTR_EDGE_KIND).map(String::as_str), Some("calls"));
        assert_eq!(
            attrs.get(ATTR_SCHEMA_VERSION).map(String::as_str),
            Some(SCHEMA_VERSION_V1)
        );
        assert_eq!(
            attrs.get("http.request.method").map(String::as_str),
            Some("POST")
        );
        assert_eq!(attrs.get("retry.attempt").map(String::as_str), Some("1"));
    }

    #[test]
    fn sensitive_keys_are_rejected() {
        let blocked = [
            "authorization",
            "Authorization",
            "password",
            "db.password",
            "token",
            "x-api-token",
            "cookie",
            "set-cookie",
            "secret",
            "client_secret",
            "connection_string",
            "user_id",
            "body",
            "payload",
        ];

        for key in blocked {
            let result = OperationAnnotation::new("order.checkout").try_add_tag(key, "redacted");
            assert!(
                matches!(result, Err(ContractError::Validation(_))),
                "expected sensitive key '{key}' to be rejected"
            );
        }
    }

    #[test]
    fn empty_tag_key_is_rejected() {
        let result = OperationAnnotation::new("order.checkout").try_add_tag("   ", "val");
        assert!(matches!(result, Err(ContractError::Validation(_))));
    }

    #[test]
    fn operation_span_attaches_canonical_fields() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let subscriber = CaptureSubscriber {
            captured: Arc::clone(&captured),
        };

        let annotation = OperationAnnotation::new("order.payment")
            .with_scenario("synthetic-order")
            .with_experiment_arm("baseline")
            .with_edge_kind("awaits");

        tracing::subscriber::with_default(subscriber, || {
            let span = operation_span("payment.authorize", &annotation);
            let _guard = span.enter();
            assert!(!span.is_disabled());
        });

        let spans = captured.lock().expect("mutex should not be poisoned");
        assert_eq!(spans.len(), 1);
        let fields = &spans[0];
        assert_eq!(
            fields.get("operation.name").map(String::as_str),
            Some("payment.authorize")
        );
        assert_eq!(
            fields.get(ATTR_OPERATION_ID).map(String::as_str),
            Some("order.payment")
        );
        assert_eq!(
            fields.get(ATTR_SCENARIO_ID).map(String::as_str),
            Some("synthetic-order")
        );
        assert_eq!(
            fields.get(ATTR_EXPERIMENT_ARM).map(String::as_str),
            Some("baseline")
        );
        assert_eq!(
            fields.get(ATTR_EDGE_KIND).map(String::as_str),
            Some("awaits")
        );
        assert_eq!(
            fields.get(ATTR_SCHEMA_VERSION).map(String::as_str),
            Some(SCHEMA_VERSION_V1)
        );
    }
}
