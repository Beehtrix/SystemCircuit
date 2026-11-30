# SystemCircuit Go SDK

Canonical operation annotation helpers and sensitive-attribute enforcement for Go services instrumented with OpenTelemetry (`go.opentelemetry.io/otel`).

The core module (`github.com/Manish0Jha/SystemCircuit/sdk/go`) has **zero external dependencies** and enforces the exact SystemCircuit `v1.0.0` attribute contract and `SECURITY.md` sensitive-key denylist.

## Canonical Attributes

| Constant | Key | Notes |
| --- | --- | --- |
| `AttrOperationID` | `systemcircuit.operation.id` | Business operation identifier |
| `AttrScenarioID` | `systemcircuit.scenario.id` | Optional scenario identifier |
| `AttrExperimentArm` | `systemcircuit.experiment.arm` | Optional experiment arm (`baseline` / `candidate`) |
| `AttrEdgeKind` | `systemcircuit.edge.kind` | Optional causal edge kind |
| `AttrSchemaVersion` | `systemcircuit.schema.version` | Always `"1.0.0"` (`SchemaVersionV1`) |

## Sensitive-Key Enforcement

Any empty/whitespace-only key or key containing any of the following case-insensitive substrings is rejected by `TryAddTag` and `TrySetSafeAttribute`:

`authorization`, `cookie`, `password`, `token`, `secret`, `connection_string`, `user_id`, `body`, `payload`

## Usage with `go.opentelemetry.io/otel`

```go
package main

import (
	"context"

	systemcircuit "github.com/Manish0Jha/SystemCircuit/sdk/go"
	"go.opentelemetry.io/otel"
	"go.opentelemetry.io/otel/attribute"
)

func handleOrder(ctx context.Context) error {
	tracer := otel.Tracer("orders-service")
	ctx, span := tracer.Start(ctx, "order.checkout")
	defer span.End()

	ann := systemcircuit.NewOperationAnnotation("order.checkout").
		WithScenario("checkout-peak").
		WithExperimentArm("candidate").
		WithEdgeKind("calls")

	if err := ann.TryAddTag("http.request.method", "POST"); err != nil {
		return err
	}

	setter := systemcircuit.SpanAttributeSetterFunc(func(key, value string) {
		span.SetAttributes(attribute.String(key, value))
	})

	systemcircuit.ApplyAnnotation(setter, ann)
	systemcircuit.TrySetSafeAttribute(setter, "retry.attempt", "1")
	return nil
}
```

## Running Tests

```bash
cd sdk/go
go test -v ./...
```
