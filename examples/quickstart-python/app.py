"""SystemCircuit Python Quickstart Example.

Demonstrates canonical OpenTelemetry operation annotations and sensitive-key
telemetry guards using ``systemcircuit_sdk``.

Run from the repository root:
    python examples/quickstart-python/app.py
"""

from __future__ import annotations

import json
import sys
from contextlib import contextmanager
from pathlib import Path
from typing import Any, Iterator

# Allow running directly from a repo checkout without requiring `pip install`.
_REPO_SDK_SRC = Path(__file__).resolve().parents[2] / "sdk" / "python" / "src"
if _REPO_SDK_SRC.is_dir() and str(_REPO_SDK_SRC) not in sys.path:
    sys.path.insert(0, str(_REPO_SDK_SRC))

from systemcircuit_sdk import (  # noqa: E402
    OperationAnnotation,
    is_sensitive_key,
    operation_span,
    try_set_safe_attribute,
)


class _InMemorySpan:
    """Minimal OpenTelemetry-compatible span object for zero-dependency execution."""

    def __init__(self, record: dict[str, Any]) -> None:
        self._record = record

    def set_attribute(self, key: str, value: Any) -> None:
        self._record["attributes"][key] = value


class _InMemoryTracer:
    """Minimal OpenTelemetry-compatible tracer capturing a hierarchical span tree.

    In production, pass ``opentelemetry.trace.get_tracer(__name__)`` instead.
    """

    def __init__(self) -> None:
        self._next_id = 1
        self._stack: list[dict[str, Any]] = []
        self._roots: list[dict[str, Any]] = []

    @contextmanager
    def start_as_current_span(
        self, name: str, attributes: dict[str, str] | None = None
    ) -> Iterator[_InMemorySpan]:
        parent = self._stack[-1] if self._stack else None
        span_id = f"{self._next_id:016d}"
        self._next_id += 1

        record: dict[str, Any] = {
            "span_id": span_id,
            "parent_span_id": parent["span_id"] if parent else None,
            "name": name,
            "attributes": dict(attributes or {}),
            "children": [],
            "ended": False,
        }
        if parent is not None:
            parent["children"].append(record)

        self._stack.append(record)
        try:
            yield _InMemorySpan(record)
        finally:
            record["ended"] = True
            record["attributes"] = dict(sorted(record["attributes"].items()))
            self._stack.pop()
            if parent is None:
                self._roots.append(record)

    @property
    def root_spans(self) -> list[dict[str, Any]]:
        return self._roots


def run_checkout_flow() -> dict[str, Any]:
    tracer = _InMemoryTracer()
    guard_audit: list[dict[str, Any]] = []

    root_annotation = (
        OperationAnnotation("order.create")
        .with_scenario("checkout-quickstart")
        .with_experiment_arm("baseline")
        .try_add_tag("service.name", "checkout-python")
    )

    # Demonstrate OperationAnnotation.try_add_tag rejecting PII/secret keys.
    rejected_error: str | None = None
    try:
        root_annotation.try_add_tag("user_id", "usr_123456")
    except ValueError as exc:
        rejected_error = str(exc)

    guard_audit.append(
        {
            "check": "OperationAnnotation.try_add_tag('user_id', ...)",
            "is_sensitive_key": is_sensitive_key("user_id"),
            "blocked": rejected_error is not None,
            "error": rejected_error,
        }
    )

    with operation_span(tracer, "POST /orders", root_annotation) as root_span:
        method_allowed = try_set_safe_attribute(root_span, "http.request.method", "POST")
        auth_allowed = try_set_safe_attribute(
            root_span, "authorization", "Bearer super-secret-token"
        )
        payload_allowed = try_set_safe_attribute(
            root_span, "request.payload", '{"card":"4111..."}'
        )

        guard_audit.extend(
            [
                {
                    "check": "try_set_safe_attribute(span, 'http.request.method', 'POST')",
                    "is_sensitive_key": is_sensitive_key("http.request.method"),
                    "allowed": method_allowed,
                },
                {
                    "check": "try_set_safe_attribute(span, 'authorization', 'Bearer ...')",
                    "is_sensitive_key": is_sensitive_key("authorization"),
                    "allowed": auth_allowed,
                },
                {
                    "check": "try_set_safe_attribute(span, 'request.payload', ...)",
                    "is_sensitive_key": is_sensitive_key("request.payload"),
                    "allowed": payload_allowed,
                },
            ]
        )

        # 1. Validate request
        validate_annotation = (
            OperationAnnotation("order.validate")
            .with_scenario("checkout-quickstart")
            .with_edge_kind("child_of")
            .try_add_tag("order.item_count", "2")
        )
        with operation_span(tracer, "order.validate", validate_annotation) as span:
            try_set_safe_attribute(span, "validation.status", "ok")

        # 2. Reserve inventory
        inventory_annotation = (
            OperationAnnotation("order.inventory")
            .with_scenario("checkout-quickstart")
            .with_edge_kind("follows_from")
            .try_add_tag("inventory.warehouse", "us-west-2")
        )
        with operation_span(tracer, "inventory.reserve", inventory_annotation) as span:
            try_set_safe_attribute(span, "inventory.reserved", "true")

        # 3. Authorize payment
        payment_annotation = (
            OperationAnnotation("order.payment")
            .with_scenario("checkout-quickstart")
            .with_edge_kind("follows_from")
            .try_add_tag("payment.provider", "synthetic-pay")
        )
        with operation_span(tracer, "payment.authorize", payment_annotation) as span:
            try_set_safe_attribute(span, "payment.status", "authorized")
            try_set_safe_attribute(span, "payment.secret_key", "sk_live_blocked")

        # 4. Persist order
        persist_annotation = (
            OperationAnnotation("order.persist")
            .with_scenario("checkout-quickstart")
            .with_edge_kind("awaits")
            .try_add_tag("db.system", "postgresql")
        )
        with operation_span(tracer, "order.persist", persist_annotation) as span:
            try_set_safe_attribute(span, "db.operation.name", "INSERT")
            try_set_safe_attribute(span, "db.password", "super-secret-password")

    return {
        "sdk": "systemcircuit_sdk",
        "scenario": "checkout-quickstart",
        "sensitive_key_guard_audit": guard_audit,
        "span_tree": tracer.root_spans,
    }


if __name__ == "__main__":
    print(json.dumps(run_checkout_flow(), indent=2))
