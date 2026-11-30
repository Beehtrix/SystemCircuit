# `@systemcircuit/sdk`

Canonical OpenTelemetry operation annotation and sensitive-key guard SDK for SystemCircuit (Node.js / TypeScript).

Designed to complement existing `@opentelemetry/api` instrumentation without replacing it. Enforces `SECURITY.md` sensitive-key rejection so credentials, tokens, cookies, and request payloads cannot be attached as telemetry attributes.

## Installation

`@systemcircuit/sdk` is **not yet published to npm**. Build it from this repository and install it by path:

```bash
# From the repository root
npm --prefix sdk/node ci
npm --prefix sdk/node run build

# From your application directory
npm install /path/to/SystemCircuit/sdk/node @opentelemetry/api
```

## Usage

```ts
import { trace } from "@opentelemetry/api";
import {
  OperationAnnotation,
  trySetSafeAttribute,
  withOperationSpan,
} from "@systemcircuit/sdk";

const tracer = trace.getTracer("checkout-service");

const annotation = new OperationAnnotation("order.payment")
  .withScenario("checkout-peak")
  .withExperimentArm("candidate")
  .withEdgeKind("calls")
  .tryAddTag("http.request.method", "POST");

const result = await withOperationSpan(
  tracer,
  "payment.authorize",
  annotation,
  async (span) => {
    trySetSafeAttribute(span, "retry.attempt", "1");
    // Sensitive keys such as "authorization" or "db.password" are rejected and never set:
    trySetSafeAttribute(span, "authorization", "Bearer redacted"); // returns false
    return { ok: true };
  },
);
```

## Testing

```bash
npm install
npm test
```
