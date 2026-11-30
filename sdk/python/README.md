# `systemcircuit-sdk`

Canonical OpenTelemetry operation annotation and sensitive-key guard SDK for SystemCircuit (Python).

Designed to complement existing OpenTelemetry instrumentation without replacing it. Has zero mandatory runtime dependencies (optional `otel` extra installs `opentelemetry-api`). Enforces `SECURITY.md` sensitive-key rejection so credentials, tokens, cookies, and request payloads cannot be attached as telemetry attributes.

## Installation

`systemcircuit-sdk` is **not yet published to PyPI**. Install it from a checkout of this repository by path:

```bash
# From the repository root
pip install ./sdk/python
# With the optional OpenTelemetry API extra:
pip install "./sdk/python[otel]"
# Or editable, for SDK development:
pip install -e "./sdk/python[otel]"
```

## Usage

```python
from opentelemetry import trace
from systemcircuit_sdk import (
    OperationAnnotation,
    operation_span,
    try_set_safe_attribute,
)

tracer = trace.get_tracer("checkout-service")

annotation = (
    OperationAnnotation("order.payment")
    .with_scenario("checkout-peak")
    .with_experiment_arm("candidate")
    .with_edge_kind("calls")
    .try_add_tag("http.request.method", "POST")
)

with operation_span(tracer, "payment.authorize", annotation) as span:
    try_set_safe_attribute(span, "retry.attempt", "1")
    # Sensitive keys such as "authorization" or "db.password" are rejected and never set:
    try_set_safe_attribute(span, "authorization", "Bearer redacted")  # returns False
```

## Testing

```powershell
# From sdk/python/
$env:PYTHONPATH = "src"
python -m unittest discover -s tests -v
```

```bash
# From sdk/python/
PYTHONPATH=src python -m unittest discover -s tests -v
```
