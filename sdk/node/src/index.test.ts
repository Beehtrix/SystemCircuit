import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { Span, SpanOptions, Tracer } from "@opentelemetry/api";

import {
  ATTR_EDGE_KIND,
  ATTR_EXPERIMENT_ARM,
  ATTR_OPERATION_ID,
  ATTR_SCHEMA_VERSION,
  ATTR_SCENARIO_ID,
  BLOCKED_SENSITIVE_KEYS,
  OperationAnnotation,
  SCHEMA_VERSION_V1,
  SYSTEMCIRCUIT_ATTRIBUTES,
  isSensitiveKey,
  trySetSafeAttribute,
  withOperationSpan,
} from "./index.js";

interface MockSpanRecord {
  attributes: Record<string, unknown>;
  ended: boolean;
}

function createMockSpan(): { span: Span; record: MockSpanRecord } {
  const record: MockSpanRecord = {
    attributes: {},
    ended: false,
  };
  const span = {
    setAttribute(key: string, value: unknown) {
      record.attributes[key] = value;
      return this;
    },
    end() {
      record.ended = true;
    },
  } as unknown as Span;

  return { span, record };
}

interface StartActiveSpanCall {
  name: string;
  options: SpanOptions | undefined;
  spanRecord: MockSpanRecord;
}

function createMockTracer(): { tracer: Tracer; calls: StartActiveSpanCall[] } {
  const calls: StartActiveSpanCall[] = [];
  const tracer = {
    startActiveSpan(
      name: string,
      optionsOrFn: SpanOptions | ((span: Span) => unknown),
      maybeFn?: (span: Span) => unknown,
    ) {
      const options = typeof optionsOrFn === "function" ? undefined : optionsOrFn;
      const fn = typeof optionsOrFn === "function" ? optionsOrFn : maybeFn!;
      const { span, record } = createMockSpan();
      if (options?.attributes) {
        for (const [k, v] of Object.entries(options.attributes)) {
          record.attributes[k] = v;
        }
      }
      calls.push({ name, options, spanRecord: record });
      return fn(span);
    },
  } as unknown as Tracer;

  return { tracer, calls };
}

describe("SystemCircuit Node.js SDK", () => {
  it("exports canonical attribute constants matching contract", () => {
    assert.equal(ATTR_OPERATION_ID, "systemcircuit.operation.id");
    assert.equal(ATTR_SCENARIO_ID, "systemcircuit.scenario.id");
    assert.equal(ATTR_EXPERIMENT_ARM, "systemcircuit.experiment.arm");
    assert.equal(ATTR_EDGE_KIND, "systemcircuit.edge.kind");
    assert.equal(ATTR_SCHEMA_VERSION, "systemcircuit.schema.version");
    assert.equal(SCHEMA_VERSION_V1, "1.0.0");

    assert.deepEqual(SYSTEMCIRCUIT_ATTRIBUTES, {
      OPERATION_ID: "systemcircuit.operation.id",
      SCENARIO_ID: "systemcircuit.scenario.id",
      EXPERIMENT_ARM: "systemcircuit.experiment.arm",
      EDGE_KIND: "systemcircuit.edge.kind",
      SCHEMA_VERSION: "systemcircuit.schema.version",
    });

    assert.deepEqual(BLOCKED_SENSITIVE_KEYS, [
      "authorization",
      "cookie",
      "password",
      "token",
      "secret",
      "connection_string",
      "user_id",
      "body",
      "payload",
    ]);
  });

  it("detects all blocked sensitive keys case-insensitively and with prefixes", () => {
    const blockedSamples = [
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
    ];

    for (const key of blockedSamples) {
      assert.equal(
        isSensitiveKey(key),
        true,
        `expected '${key}' to be classified as sensitive`,
      );
    }

    const safeSamples = [
      "http.request.method",
      "http.route",
      "retry.attempt",
      "db.system",
      "systemcircuit.operation.id",
    ];

    for (const key of safeSamples) {
      assert.equal(
        isSensitiveKey(key),
        false,
        `expected '${key}' to be classified as safe`,
      );
    }
  });

  it("builds OperationAnnotation with canonical and safe tags in deterministic order", () => {
    const annotation = new OperationAnnotation("order.inventory")
      .withScenario("checkout-peak")
      .withExperimentArm("candidate")
      .withEdgeKind("calls")
      .tryAddTag("retry.attempt", "1")
      .tryAddTag("http.request.method", "POST");

    assert.equal(annotation.operationId, "order.inventory");
    assert.equal(annotation.scenarioId, "checkout-peak");
    assert.equal(annotation.experimentArm, "candidate");
    assert.equal(annotation.edgeKind, "calls");

    const attrs = annotation.toAttributes();
    assert.deepEqual(attrs, {
      "http.request.method": "POST",
      "retry.attempt": "1",
      "systemcircuit.edge.kind": "calls",
      "systemcircuit.experiment.arm": "candidate",
      "systemcircuit.operation.id": "order.inventory",
      "systemcircuit.scenario.id": "checkout-peak",
      "systemcircuit.schema.version": "1.0.0",
    });

    assert.deepEqual(Object.keys(attrs), Object.keys(attrs).sort());
  });

  it("rejects all sensitive and empty keys in OperationAnnotation.tryAddTag", () => {
    const rejectedKeys = [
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
    ];

    for (const key of rejectedKeys) {
      assert.throws(
        () => new OperationAnnotation("order.checkout").tryAddTag(key, "redacted"),
        Error,
        `expected tryAddTag to reject '${key}'`,
      );
    }
  });

  it("trySetSafeAttribute sets safe attributes and refuses sensitive or empty keys", () => {
    const { span, record } = createMockSpan();

    assert.equal(trySetSafeAttribute(span, "http.request.method", "GET"), true);
    assert.equal(trySetSafeAttribute(span, "retry.attempt", "2"), true);
    assert.equal(trySetSafeAttribute(span, "", "val"), false);
    assert.equal(trySetSafeAttribute(span, "   ", "val"), false);
    assert.equal(trySetSafeAttribute(span, "Authorization", "Bearer secret"), false);
    assert.equal(trySetSafeAttribute(span, "db.password", "hunter2"), false);
    assert.equal(trySetSafeAttribute(span, "request.payload", "{}"), false);

    assert.deepEqual(record.attributes, {
      "http.request.method": "GET",
      "retry.attempt": "2",
    });
  });

  it("withOperationSpan attaches canonical attributes and ends span on sync return", () => {
    const { tracer, calls } = createMockTracer();
    const annotation = new OperationAnnotation("order.payment")
      .withScenario("synthetic-order")
      .withExperimentArm("baseline")
      .withEdgeKind("awaits");

    const result = withOperationSpan(
      tracer,
      "payment.authorize",
      annotation,
      (span) => {
        assert.equal(trySetSafeAttribute(span, "http.route", "/pay"), true);
        assert.equal(trySetSafeAttribute(span, "x-api-token", "nope"), false);
        return "authorized";
      },
    );

    assert.equal(result, "authorized");
    assert.equal(calls.length, 1);
    const call = calls[0]!;
    assert.equal(call.name, "payment.authorize");
    assert.equal(call.spanRecord.ended, true);
    assert.deepEqual(call.spanRecord.attributes, {
      "http.route": "/pay",
      "systemcircuit.edge.kind": "awaits",
      "systemcircuit.experiment.arm": "baseline",
      "systemcircuit.operation.id": "order.payment",
      "systemcircuit.scenario.id": "synthetic-order",
      "systemcircuit.schema.version": "1.0.0",
    });
  });

  it("withOperationSpan ends span on synchronous exception and rethrows", () => {
    const { tracer, calls } = createMockTracer();
    const annotation = new OperationAnnotation("order.fail");

    assert.throws(
      () =>
        withOperationSpan(tracer, "order.fail", annotation, () => {
          throw new Error("boom");
        }),
      /boom/,
    );

    assert.equal(calls.length, 1);
    assert.equal(calls[0]!.spanRecord.ended, true);
  });

  it("withOperationSpan ends span after async Promise resolves", async () => {
    const { tracer, calls } = createMockTracer();
    const annotation = new OperationAnnotation("order.async");

    const value = await withOperationSpan(
      tracer,
      "order.async",
      annotation,
      async (span) => {
        trySetSafeAttribute(span, "db.system", "postgresql");
        await Promise.resolve();
        return 42;
      },
    );

    assert.equal(value, 42);
    assert.equal(calls.length, 1);
    assert.equal(calls[0]!.spanRecord.ended, true);
    assert.equal(calls[0]!.spanRecord.attributes["db.system"], "postgresql");
  });
});
