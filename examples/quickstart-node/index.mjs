/**
 * SystemCircuit Node.js Quickstart Example
 *
 * Demonstrates canonical OpenTelemetry operation annotations and sensitive-key
 * telemetry guards using `@systemcircuit/sdk` directly from `../../sdk/node/dist/index.js`.
 *
 * Run:
 *   node examples/quickstart-node/index.mjs
 */

import {
  OperationAnnotation,
  isSensitiveKey,
  trySetSafeAttribute,
  withOperationSpan,
} from "../../sdk/node/dist/index.js";

/**
 * Minimal in-memory OpenTelemetry-compatible tracer for zero-dependency execution.
 * In production, pass your real `@opentelemetry/api` `trace.getTracer(...)` instance.
 */
class InMemoryTracer {
  #nextId = 1;
  #stack = [];
  #finished = [];

  startActiveSpan(name, options, fn) {
    const parent = this.#stack.length > 0 ? this.#stack[this.#stack.length - 1] : null;
    const spanId = String(this.#nextId++).padStart(16, "0");
    const record = {
      span_id: spanId,
      parent_span_id: parent ? parent.span_id : null,
      name,
      attributes: { ...(options?.attributes ?? {}) },
      children: [],
      ended: false,
    };

    if (parent) {
      parent.children.push(record);
    }

    const span = {
      setAttribute(key, value) {
        record.attributes[key] = value;
        return span;
      },
      end() {
        if (!record.ended) {
          record.ended = true;
          // Sort attributes deterministically for clean JSON output.
          const sorted = {};
          for (const key of Object.keys(record.attributes).sort()) {
            sorted[key] = record.attributes[key];
          }
          record.attributes = sorted;
        }
      },
    };

    this.#stack.push(record);
    try {
      const result = fn(span);
      if (result && typeof result.then === "function") {
        return result.finally(() => {
          this.#stack.pop();
          if (!parent) {
            this.#finished.push(record);
          }
        });
      }
      this.#stack.pop();
      if (!parent) {
        this.#finished.push(record);
      }
      return result;
    } catch (error) {
      this.#stack.pop();
      throw error;
    }
  }

  getRootSpans() {
    return this.#finished;
  }
}

function runCheckoutFlow() {
  const tracer = new InMemoryTracer();
  const guardAudit = [];

  const rootAnnotation = new OperationAnnotation("order.create")
    .withScenario("checkout-quickstart")
    .withExperimentArm("baseline")
    .tryAddTag("service.name", "checkout-node");

  // Demonstrate OperationAnnotation.tryAddTag rejecting a sensitive key.
  let tagRejectedError = null;
  try {
    rootAnnotation.tryAddTag("authorization", "Bearer super-secret-token");
  } catch (err) {
    tagRejectedError = err instanceof Error ? err.message : String(err);
  }
  guardAudit.push({
    check: "OperationAnnotation.tryAddTag('authorization', ...)",
    is_sensitive_key: isSensitiveKey("authorization"),
    blocked: tagRejectedError !== null,
    error: tagRejectedError,
  });

  withOperationSpan(tracer, "POST /orders", rootAnnotation, (rootSpan) => {
    // Demonstrate trySetSafeAttribute allowing safe metadata and blocking sensitive keys.
    const methodAllowed = trySetSafeAttribute(rootSpan, "http.request.method", "POST");
    const authAllowed = trySetSafeAttribute(
      rootSpan,
      "authorization",
      "Bearer super-secret-token",
    );

    guardAudit.push(
      {
        check: "trySetSafeAttribute(span, 'http.request.method', 'POST')",
        is_sensitive_key: isSensitiveKey("http.request.method"),
        allowed: methodAllowed,
      },
      {
        check: "trySetSafeAttribute(span, 'authorization', 'Bearer ...')",
        is_sensitive_key: isSensitiveKey("authorization"),
        allowed: authAllowed,
      },
    );

    // 1. Validate request
    const validateAnnotation = new OperationAnnotation("order.validate")
      .withScenario("checkout-quickstart")
      .withEdgeKind("child_of")
      .tryAddTag("order.item_count", "2");
    withOperationSpan(tracer, "order.validate", validateAnnotation, (span) => {
      trySetSafeAttribute(span, "validation.status", "ok");
    });

    // 2. Check inventory
    const inventoryAnnotation = new OperationAnnotation("order.inventory")
      .withScenario("checkout-quickstart")
      .withEdgeKind("follows_from")
      .tryAddTag("inventory.warehouse", "us-west-2");
    withOperationSpan(tracer, "inventory.reserve", inventoryAnnotation, (span) => {
      trySetSafeAttribute(span, "inventory.reserved", "true");
    });

    // 3. Authorize payment
    const paymentAnnotation = new OperationAnnotation("order.payment")
      .withScenario("checkout-quickstart")
      .withEdgeKind("follows_from")
      .tryAddTag("payment.provider", "synthetic-pay");
    withOperationSpan(tracer, "payment.authorize", paymentAnnotation, (span) => {
      trySetSafeAttribute(span, "payment.status", "authorized");
      // Also confirm card/session secrets are blocked on child spans.
      trySetSafeAttribute(span, "payment.session_token", "tok_live_secret");
    });

    // 4. Persist order
    const persistAnnotation = new OperationAnnotation("order.persist")
      .withScenario("checkout-quickstart")
      .withEdgeKind("awaits")
      .tryAddTag("db.system", "postgresql");
    withOperationSpan(tracer, "order.persist", persistAnnotation, (span) => {
      trySetSafeAttribute(span, "db.operation.name", "INSERT");
      trySetSafeAttribute(span, "db.connection_string", "postgres://user:pass@host/db");
    });
  });

  const output = {
    sdk: "@systemcircuit/sdk",
    scenario: "checkout-quickstart",
    sensitive_key_guard_audit: guardAudit,
    span_tree: tracer.getRootSpans(),
  };

  console.log(JSON.stringify(output, null, 2));
}

runCheckoutFlow();
