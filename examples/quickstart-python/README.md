# SystemCircuit Python Quickstart

Minimal runnable Python example using `systemcircuit_sdk` (automatically adds `sdk/python/src` to `sys.path` when run from a repository checkout).

## What It Demonstrates

1. **Canonical operation annotations** via `OperationAnnotation` and `operation_span` across an e-commerce checkout flow:
   - `order.create` -> `order.validate`, `order.inventory`, `order.payment`, `order.persist`
2. **Zero-trust PII/secret key rejection** via `is_sensitive_key`, `OperationAnnotation.try_add_tag`, and `try_set_safe_attribute`:
   - `http.request.method` is allowed (`True`)
   - `user_id`, `authorization`, `request.payload`, `payment.secret_key`, and `db.password` are rejected (`False` / raises `ValueError`)
3. **Deterministic canonical span tree** printed as JSON to stdout.

## Run

From the repository root:

```bash
python examples/quickstart-python/app.py
```

Or install the SDK in editable mode first:

```bash
pip install -e sdk/python
python examples/quickstart-python/app.py
```
