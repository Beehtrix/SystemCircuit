# SystemCircuit Java SDK

Canonical operation annotation helpers and sensitive-attribute enforcement for Java 17+ services instrumented with OpenTelemetry (`io.opentelemetry:opentelemetry-api`).

Enforces the exact SystemCircuit `v1.0.0` attribute contract and `SECURITY.md` sensitive-key denylist.

## Maven Dependency

The artifact is **not yet published to Maven Central**. Install it into your local Maven repository from source first (`mvn -f sdk/java/pom.xml install`), then reference it:

```xml
<dependency>
    <groupId>io.systemcircuit</groupId>
    <artifactId>systemcircuit-sdk</artifactId>
    <version>0.1.0-alpha.0</version>
</dependency>
```

## Canonical Attributes

| Constant | Key | Notes |
| --- | --- | --- |
| `SystemCircuitAttributes.ATTR_OPERATION_ID` | `systemcircuit.operation.id` | Business operation identifier |
| `SystemCircuitAttributes.ATTR_SCENARIO_ID` | `systemcircuit.scenario.id` | Optional scenario identifier |
| `SystemCircuitAttributes.ATTR_EXPERIMENT_ARM` | `systemcircuit.experiment.arm` | Optional experiment arm (`baseline` / `candidate`) |
| `SystemCircuitAttributes.ATTR_EDGE_KIND` | `systemcircuit.edge.kind` | Optional causal edge kind |
| `SystemCircuitAttributes.ATTR_SCHEMA_VERSION` | `systemcircuit.schema.version` | Always `"1.0.0"` (`SCHEMA_VERSION_V1`) |

## Sensitive-Key Enforcement

Any null, blank, or sensitive key containing any of the following case-insensitive substrings is rejected by `OperationAnnotation.tryAddTag` (throws `IllegalArgumentException`) and `SystemCircuitTracer.trySetSafeAttribute` (returns `false`):

`authorization`, `cookie`, `password`, `token`, `secret`, `connection_string`, `user_id`, `body`, `payload`

## Usage with OpenTelemetry Java

```java
import io.opentelemetry.api.GlobalOpenTelemetry;
import io.opentelemetry.api.trace.Span;
import io.opentelemetry.api.trace.Tracer;
import io.opentelemetry.context.Scope;
import io.systemcircuit.sdk.OperationAnnotation;
import io.systemcircuit.sdk.SystemCircuitTracer;

public class OrderController {
    private static final Tracer TRACER = GlobalOpenTelemetry.getTracer("orders-service");

    public void checkout() {
        OperationAnnotation annotation = new OperationAnnotation("order.checkout")
                .withScenario("checkout-peak")
                .withExperimentArm("candidate")
                .withEdgeKind("calls")
                .tryAddTag("http.request.method", "POST");

        Span span = SystemCircuitTracer.startOperation(TRACER, "order.checkout", annotation);
        try (Scope scope = span.makeCurrent()) {
            SystemCircuitTracer.trySetSafeAttribute(span, "retry.attempt", "1");
            // business logic
        } finally {
            span.end();
        }
    }
}
```

## Running Tests

```bash
cd sdk/java
mvn test
```
