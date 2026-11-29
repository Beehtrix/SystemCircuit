# SystemCircuit Local Web Explorer

Interactive React 19 + TypeScript + `@xyflow/react` (MIT core only) local execution graph explorer for SystemCircuit.

## Security & Dependency Posture

- **MIT Core Only**: Uses `@xyflow/react` (MIT open-source core) with zero `@xyflow/pro` packages and zero AI/LLM dependencies.
- **Localhost-Only by Default**: Vite dev/preview server binds strictly to `127.0.0.1`, and the API client refuses non-loopback server URLs.
- **Path-Traversal Protection**: Validates `run_id` and `trace_id` against `^[A-Za-z0-9._-]+$` before issuing HTTP requests.
- **Safe Rendering**: All graph attributes, evidence claims, and warnings are rendered as escaped React JSX text (never `dangerouslySetInnerHTML`).
- **Epistemic Transparency**: Completeness status, clock quality, `is_lower_bound_only` warnings, outcome stratification caveats, unmatched operations, and fixed-DAG simulation assumptions are always visible.

## Quick Start

```bash
cd ui
npm install
npm run dev
```

Open `http://127.0.0.1:5173` in your browser.

### Production Build (Type-Check + Bundle)

```bash
cd ui
npm run build
```

Runs `tsc --noEmit && vite build` and outputs static assets to `ui/dist/`.

## Modes of Operation

1. **Offline Demo Mode (Default)**:
   - Immediately loads the embedded worked example (`Root 100ms: setup 10ms, parallel A=70ms & B=40ms, join+final 20ms`) and a sample baseline-vs-candidate comparison report.
   - Use **Upload Graph JSON** (e.g., `fixtures/synthetic/worked_example.json`) or **Upload Comparison JSON** to inspect local artifacts directly in the browser without starting a server.
2. **Live Server Mode (`http://127.0.0.1:8090`)**:
   - Start `sc serve --store <runs-dir>` on `127.0.0.1:8090`, then click **Connect Live** in the explorer header to browse runs (`GET /v1/runs`), inspect traces (`GET /v1/runs/{run_id}/graphs/{trace_id}`), compare runs (`POST /v1/comparisons`), and execute fixed-DAG counterfactual simulations (`POST /v1/simulations`).
