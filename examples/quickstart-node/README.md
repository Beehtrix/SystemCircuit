# SystemCircuit Node.js Quickstart

Minimal runnable Node.js (ESM) example using `@systemcircuit/sdk` directly from `sdk/node/dist/index.js`.

## What It Demonstrates

1. **Canonical operation annotations** via `OperationAnnotation` and `withOperationSpan` across an e-commerce checkout flow:
   - `order.create` -> `order.validate`, `order.inventory`, `order.payment`, `order.persist`
2. **Zero-trust sensitive-key blocking** via `isSensitiveKey`, `OperationAnnotation.tryAddTag`, and `trySetSafeAttribute`:
   - `http.request.method` is allowed (`true`)
   - `authorization`, `payment.session_token`, and `db.connection_string` are blocked (`false` / throws)
3. **Deterministic canonical span tree** printed as JSON to stdout.

## Run

From the repository root:

```bash
node examples/quickstart-node/index.mjs
```

If `sdk/node/dist/index.js` has not been built yet:

```bash
npm --prefix sdk/node run build
node examples/quickstart-node/index.mjs
```
