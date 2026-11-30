# SystemCircuit C++17 SDK

Header-only C++17 canonical operation annotation helpers and sensitive-attribute enforcement for services instrumented with `opentelemetry-cpp`.

The `systemcircuit_sdk` CMake `INTERFACE` library has **zero external dependencies** and enforces the exact SystemCircuit `v1.0.0` attribute contract and `SECURITY.md` sensitive-key denylist.

## Canonical Attributes

| Constant | Key | Notes |
| --- | --- | --- |
| `systemcircuit::kAttrOperationId` | `systemcircuit.operation.id` | Business operation identifier |
| `systemcircuit::kAttrScenarioId` | `systemcircuit.scenario.id` | Optional scenario identifier |
| `systemcircuit::kAttrExperimentArm` | `systemcircuit.experiment.arm` | Optional experiment arm (`baseline` / `candidate`) |
| `systemcircuit::kAttrEdgeKind` | `systemcircuit.edge.kind` | Optional causal edge kind |
| `systemcircuit::kAttrSchemaVersion` | `systemcircuit.schema.version` | Always `"1.0.0"` (`kSchemaVersionV1`) |

## Sensitive-Key Enforcement

Any empty/whitespace-only key or key containing any of the following case-insensitive substrings is rejected by `OperationAnnotation::try_add_tag` and `try_set_safe_attribute`:

`authorization`, `cookie`, `password`, `token`, `secret`, `connection_string`, `user_id`, `body`, `payload`

## CMake Integration

```cmake
add_subdirectory(path/to/SystemCircuit/sdk/cpp)
target_link_libraries(my_service PRIVATE systemcircuit::sdk)
```

## Usage with `opentelemetry-cpp`

```cpp
#include <opentelemetry/trace/provider.h>
#include <systemcircuit/sdk.hpp>

void handle_order() {
    auto provider = opentelemetry::trace::Provider::GetTracerProvider();
    auto tracer = provider->GetTracer("orders-service");
    auto span = tracer->StartSpan("order.checkout");

    systemcircuit::OperationAnnotation ann("order.checkout");
    ann.with_scenario("checkout-peak")
        .with_experiment_arm("candidate")
        .with_edge_kind("calls");
    ann.try_add_tag("http.request.method", "POST");

    systemcircuit::apply_annotation(*span, ann);
    systemcircuit::try_set_safe_attribute(*span, "retry.attempt", "1");

    span->End();
}
```

## Building and Running Tests

```bash
cd sdk/cpp
cmake -B build
cmake --build build
ctest --test-dir build --output-on-failure
```
