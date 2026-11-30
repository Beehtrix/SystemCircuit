"""Unit tests for the SystemCircuit Python SDK."""

from __future__ import annotations

from contextlib import contextmanager
from typing import Any, Iterator
import unittest

from systemcircuit_sdk import (
    ATTR_EDGE_KIND,
    ATTR_EXPERIMENT_ARM,
    ATTR_OPERATION_ID,
    ATTR_SCENARIO_ID,
    ATTR_SCHEMA_VERSION,
    BLOCKED_SENSITIVE_KEYS,
    SCHEMA_VERSION_V1,
    OperationAnnotation,
    is_sensitive_key,
    operation_span,
    try_set_safe_attribute,
)


class _MockSpan:
    def __init__(self, attributes: dict[str, Any] | None = None) -> None:
        self.attributes: dict[str, Any] = dict(attributes or {})
        self.exited: bool = False

    def set_attribute(self, key: str, value: Any) -> None:
        self.attributes[key] = value


class _MockTracer:
    def __init__(self) -> None:
        self.calls: list[tuple[str, dict[str, Any], _MockSpan]] = []

    @contextmanager
    def start_as_current_span(
        self, name: str, attributes: dict[str, Any] | None = None
    ) -> Iterator[_MockSpan]:
        span = _MockSpan(attributes=attributes)
        self.calls.append((name, dict(attributes or {}), span))
        try:
            yield span
        finally:
            span.exited = True


class SystemCircuitSdkTests(unittest.TestCase):
    def test_canonical_constants_match_contract(self) -> None:
        self.assertEqual(ATTR_OPERATION_ID, "systemcircuit.operation.id")
        self.assertEqual(ATTR_SCENARIO_ID, "systemcircuit.scenario.id")
        self.assertEqual(ATTR_EXPERIMENT_ARM, "systemcircuit.experiment.arm")
        self.assertEqual(ATTR_EDGE_KIND, "systemcircuit.edge.kind")
        self.assertEqual(ATTR_SCHEMA_VERSION, "systemcircuit.schema.version")
        self.assertEqual(SCHEMA_VERSION_V1, "1.0.0")
        self.assertEqual(
            BLOCKED_SENSITIVE_KEYS,
            (
                "authorization",
                "cookie",
                "password",
                "token",
                "secret",
                "connection_string",
                "user_id",
                "body",
                "payload",
            ),
        )

    def test_is_sensitive_key_blocks_all_tokens_case_insensitively_and_prefixed(
        self,
    ) -> None:
        blocked = [
            "authorization",
            "Authorization",
            "http.header.authorization",
            "cookie",
            "Set-Cookie",
            "password",
            "db.password",
            "token",
            "x-api-token",
            "secret",
            "Client_Secret",
            "connection_string",
            "db.connection_string",
            "user_id",
            "AUTH_USER_ID",
            "body",
            "http.request.body",
            "payload",
            "event.payload",
        ]
        for key in blocked:
            with self.subTest(key=key):
                self.assertTrue(is_sensitive_key(key))

        safe = [
            "http.request.method",
            "http.route",
            "retry.attempt",
            "db.system",
            "systemcircuit.operation.id",
        ]
        for key in safe:
            with self.subTest(key=key):
                self.assertFalse(is_sensitive_key(key))

    def test_builder_records_canonical_and_safe_tags_in_sorted_order(self) -> None:
        annotation = (
            OperationAnnotation("order.inventory")
            .with_scenario("checkout-peak")
            .with_experiment_arm("candidate")
            .with_edge_kind("calls")
            .try_add_tag("retry.attempt", "1")
            .try_add_tag("http.request.method", "POST")
        )

        self.assertEqual(annotation.operation_id, "order.inventory")
        self.assertEqual(annotation.scenario_id, "checkout-peak")
        self.assertEqual(annotation.experiment_arm, "candidate")
        self.assertEqual(annotation.edge_kind, "calls")

        attrs = annotation.to_attributes()
        self.assertEqual(
            attrs,
            {
                "http.request.method": "POST",
                "retry.attempt": "1",
                "systemcircuit.edge.kind": "calls",
                "systemcircuit.experiment.arm": "candidate",
                "systemcircuit.operation.id": "order.inventory",
                "systemcircuit.scenario.id": "checkout-peak",
                "systemcircuit.schema.version": "1.0.0",
            },
        )
        self.assertEqual(list(attrs.keys()), sorted(attrs.keys()))

    def test_try_add_tag_rejects_sensitive_and_empty_keys(self) -> None:
        rejected = [
            "",
            "   ",
            "\t\n",
            "authorization",
            "Authorization",
            "cookie",
            "set-cookie",
            "password",
            "db.password",
            "token",
            "x-api-token",
            "secret",
            "client_secret",
            "connection_string",
            "pg.connection_string",
            "user_id",
            "actor.user_id",
            "body",
            "request.body",
            "payload",
            "message.payload",
        ]
        for key in rejected:
            with self.subTest(key=key):
                with self.assertRaises(ValueError):
                    OperationAnnotation("order.checkout").try_add_tag(key, "redacted")

    def test_try_set_safe_attribute_sets_safe_and_blocks_sensitive_or_empty(
        self,
    ) -> None:
        span = _MockSpan()

        self.assertTrue(try_set_safe_attribute(span, "http.request.method", "GET"))
        self.assertTrue(try_set_safe_attribute(span, "retry.attempt", "2"))
        self.assertFalse(try_set_safe_attribute(span, "", "val"))
        self.assertFalse(try_set_safe_attribute(span, "   ", "val"))
        self.assertFalse(
            try_set_safe_attribute(span, "Authorization", "Bearer secret")
        )
        self.assertFalse(try_set_safe_attribute(span, "db.password", "hunter2"))
        self.assertFalse(try_set_safe_attribute(span, "request.payload", "{}"))

        self.assertEqual(
            span.attributes,
            {
                "http.request.method": "GET",
                "retry.attempt": "2",
            },
        )

    def test_operation_span_context_manager_attaches_canonical_attributes(
        self,
    ) -> None:
        tracer = _MockTracer()
        annotation = (
            OperationAnnotation("order.payment")
            .with_scenario("synthetic-order")
            .with_experiment_arm("baseline")
            .with_edge_kind("awaits")
        )

        with operation_span(tracer, "payment.authorize", annotation) as span:
            self.assertTrue(try_set_safe_attribute(span, "http.route", "/pay"))
            self.assertFalse(try_set_safe_attribute(span, "x-api-token", "nope"))
            self.assertFalse(span.exited)

        self.assertEqual(len(tracer.calls), 1)
        name, initial_attrs, recorded_span = tracer.calls[0]
        self.assertEqual(name, "payment.authorize")
        self.assertTrue(recorded_span.exited)
        self.assertEqual(
            initial_attrs,
            {
                "systemcircuit.edge.kind": "awaits",
                "systemcircuit.experiment.arm": "baseline",
                "systemcircuit.operation.id": "order.payment",
                "systemcircuit.scenario.id": "synthetic-order",
                "systemcircuit.schema.version": "1.0.0",
            },
        )
        self.assertEqual(recorded_span.attributes["http.route"], "/pay")
        self.assertNotIn("x-api-token", recorded_span.attributes)

    def test_operation_span_exits_cleanly_on_exception(self) -> None:
        tracer = _MockTracer()
        annotation = OperationAnnotation("order.fail")

        with self.assertRaisesRegex(RuntimeError, "boom"):
            with operation_span(tracer, "order.fail", annotation):
                raise RuntimeError("boom")

        self.assertEqual(len(tracer.calls), 1)
        self.assertTrue(tracer.calls[0][2].exited)


if __name__ == "__main__":
    unittest.main()
