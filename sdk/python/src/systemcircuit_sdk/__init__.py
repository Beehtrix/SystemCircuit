"""Canonical OpenTelemetry operation annotation and sensitive-key guard SDK for SystemCircuit.

Designed to complement existing OpenTelemetry instrumentation without replacing it.
Enforces ``SECURITY.md`` sensitive-key rejection so credentials, tokens, cookies, and
request payloads cannot be attached as operation annotations.
"""

from __future__ import annotations

from contextlib import contextmanager
from dataclasses import dataclass, field
from typing import Any, Iterator

ATTR_OPERATION_ID: str = "systemcircuit.operation.id"
"""Canonical OpenTelemetry attribute key for business operation identity."""

ATTR_SCENARIO_ID: str = "systemcircuit.scenario.id"
"""Canonical OpenTelemetry attribute key for scenario identifier."""

ATTR_EXPERIMENT_ARM: str = "systemcircuit.experiment.arm"
"""Canonical OpenTelemetry attribute key for experiment arm (``baseline`` or ``candidate``)."""

ATTR_EDGE_KIND: str = "systemcircuit.edge.kind"
"""Canonical OpenTelemetry attribute key for causal edge kind metadata."""

ATTR_SCHEMA_VERSION: str = "systemcircuit.schema.version"
"""Canonical OpenTelemetry attribute key for the SystemCircuit contract schema version."""

SCHEMA_VERSION_V1: str = "1.0.0"
"""Canonical SystemCircuit contract schema version v1."""

BLOCKED_SENSITIVE_KEYS: tuple[str, ...] = (
    "authorization",
    "cookie",
    "password",
    "token",
    "secret",
    "connection_string",
    "user_id",
    "body",
    "payload",
)
"""Explicitly denied sensitive attribute key substrings per ``SECURITY.md``."""


def is_sensitive_key(key: str) -> bool:
    """Return ``True`` if ``key`` matches any blocked sensitive attribute token (case-insensitive)."""
    lower = key.lower()
    return any(lower == blocked or blocked in lower for blocked in BLOCKED_SENSITIVE_KEYS)


@dataclass
class OperationAnnotation:
    """Safe builder for canonical SystemCircuit operation metadata attached to spans.

    Rejects empty/whitespace-only keys and sensitive keys (such as ``authorization``,
    ``password``, ``token``, ``cookie``, ``secret``, ``connection_string``, ``user_id``,
    ``body``, and ``payload``).
    """

    operation_id: str
    scenario_id: str | None = None
    experiment_arm: str | None = None
    edge_kind: str | None = None
    extra_tags: dict[str, str] = field(default_factory=dict)

    def with_scenario(self, scenario_id: str) -> OperationAnnotation:
        """Attach a canonical ``systemcircuit.scenario.id`` value."""
        self.scenario_id = scenario_id
        return self

    def with_experiment_arm(self, experiment_arm: str) -> OperationAnnotation:
        """Attach a canonical ``systemcircuit.experiment.arm`` value."""
        self.experiment_arm = experiment_arm
        return self

    def with_edge_kind(self, edge_kind: str) -> OperationAnnotation:
        """Attach a canonical ``systemcircuit.edge.kind`` value."""
        self.edge_kind = edge_kind
        return self

    def try_add_tag(self, key: str, value: str) -> OperationAnnotation:
        """Attach an additional tag after enforcing non-empty and sensitive-key checks.

        Raises ``ValueError`` if ``key`` is empty/whitespace-only or matches any blocked
        sensitive key token in :data:`BLOCKED_SENSITIVE_KEYS`.
        """
        if not key.strip():
            raise ValueError("annotation tag key must not be empty")
        if is_sensitive_key(key):
            raise ValueError(
                f"refusing to attach sensitive telemetry attribute key '{key}'"
            )
        self.extra_tags[key] = value
        return self

    def to_attributes(self) -> dict[str, str]:
        """Materialize all canonical and extra attributes into a deterministic key-sorted dict."""
        attrs: dict[str, str] = dict(self.extra_tags)
        attrs[ATTR_OPERATION_ID] = self.operation_id
        attrs[ATTR_SCHEMA_VERSION] = SCHEMA_VERSION_V1
        if self.scenario_id is not None:
            attrs[ATTR_SCENARIO_ID] = self.scenario_id
        if self.experiment_arm is not None:
            attrs[ATTR_EXPERIMENT_ARM] = self.experiment_arm
        if self.edge_kind is not None:
            attrs[ATTR_EDGE_KIND] = self.edge_kind
        return dict(sorted(attrs.items()))


def try_set_safe_attribute(span: Any, key: str, value: str) -> bool:
    """Set ``key`` and ``value`` on ``span`` only if ``key`` is non-empty and not sensitive.

    Returns ``True`` if the attribute was set, or ``False`` if rejected.
    """
    if not key.strip() or is_sensitive_key(key):
        return False
    span.set_attribute(key, value)
    return True


@contextmanager
def operation_span(
    tracer: Any,
    name: str,
    annotation: OperationAnnotation,
) -> Iterator[Any]:
    """Context manager wrapping ``tracer.start_as_current_span`` with canonical attributes."""
    with tracer.start_as_current_span(
        name, attributes=annotation.to_attributes()
    ) as span:
        yield span


__all__ = [
    "ATTR_EDGE_KIND",
    "ATTR_EXPERIMENT_ARM",
    "ATTR_OPERATION_ID",
    "ATTR_SCENARIO_ID",
    "ATTR_SCHEMA_VERSION",
    "BLOCKED_SENSITIVE_KEYS",
    "SCHEMA_VERSION_V1",
    "OperationAnnotation",
    "is_sensitive_key",
    "operation_span",
    "try_set_safe_attribute",
]
