#!/usr/bin/env bash
# End-to-end SystemCircuit CLI (`sc`) quickstart walkthrough.
#
# Runs `sc version`, `sc plugins`, multi-format `sc import` (worked example,
# C# and Rust gold OTLP, Datadog, Kusto), `sc graph`, `sc compare`,
# `sc simulate` (`branch_b -> 10ms` vs `branch_a -> 30ms`), `sc prune`,
# `sc view`, and `sc experiment plan` against an isolated temporary store.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
MANIFEST_PATH="${SCRIPT_DIR}/experiment-manifest.json"

if [[ -x "${REPO_ROOT}/target/release/sc" ]]; then
  SC_CMD=("${REPO_ROOT}/target/release/sc")
elif [[ -x "${REPO_ROOT}/target/debug/sc" ]]; then
  SC_CMD=("${REPO_ROOT}/target/debug/sc")
else
  SC_CMD=(cargo run --quiet --manifest-path "${REPO_ROOT}/Cargo.toml" -p systemcircuit-cli --)
fi

TMP_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/sc-quickstart-XXXXXX")"
STORE_DIR="${TMP_ROOT}/runs"
OUT_DIR="${TMP_ROOT}/out"
mkdir -p "${STORE_DIR}" "${OUT_DIR}"

cleanup() {
  if [[ "${KEEP_TEMP:-0}" != "1" ]]; then
    rm -rf "${TMP_ROOT}"
  else
    echo "Kept temporary workspace at: ${TMP_ROOT}"
  fi
}
trap cleanup EXIT

echo "=== SystemCircuit CLI Walkthrough ==="
echo "Temporary workspace: ${TMP_ROOT}"

echo ""
echo "[1/9] sc version"
"${SC_CMD[@]}" version

echo ""
echo "[2/9] sc plugins"
"${SC_CMD[@]}" plugins

echo ""
echo "[3/9] sc import (worked example + C#/Rust gold OTLP + Datadog + Kusto)"
"${SC_CMD[@]}" import "${REPO_ROOT}/fixtures/synthetic/worked_example.json" \
  --run worked-example \
  --store "${STORE_DIR}"

"${SC_CMD[@]}" import "${REPO_ROOT}/fixtures/migration/traces/csharp-order-gold.otlp.json" \
  --run csharp-gold \
  --format otlp \
  --store "${STORE_DIR}"

"${SC_CMD[@]}" import "${REPO_ROOT}/fixtures/migration/traces/rust-order-gold.otlp.json" \
  --run rust-gold \
  --format otlp \
  --store "${STORE_DIR}"

"${SC_CMD[@]}" import "${REPO_ROOT}/fixtures/synthetic/vendors/datadog.json" \
  --run vendor-datadog \
  --format datadog \
  --store "${STORE_DIR}"

"${SC_CMD[@]}" import "${REPO_ROOT}/fixtures/synthetic/vendors/kusto.json" \
  --run vendor-kusto \
  --format kusto \
  --store "${STORE_DIR}"

echo ""
echo "[4/9] sc graph (worked-example)"
"${SC_CMD[@]}" graph \
  --run worked-example \
  --store "${STORE_DIR}" > "${OUT_DIR}/graph.json"
echo "  wrote ${OUT_DIR}/graph.json"

echo ""
echo "[5/9] sc compare (csharp-gold vs rust-gold with operation mapping)"
"${SC_CMD[@]}" compare \
  --baseline csharp-gold \
  --candidate rust-gold \
  --mapping "${REPO_ROOT}/fixtures/migration/operation-mapping.v1.json" \
  --store "${STORE_DIR}" > "${OUT_DIR}/compare.json"
echo "  wrote ${OUT_DIR}/compare.json"

echo ""
echo "[6/9] sc simulate (branch_b -> 10ms vs branch_a -> 30ms)"
"${SC_CMD[@]}" simulate \
  --run worked-example \
  --node branch_b \
  --duration-ms 10 \
  --store "${STORE_DIR}"

"${SC_CMD[@]}" simulate \
  --run worked-example \
  --node branch_a \
  --duration-ms 30 \
  --store "${STORE_DIR}" | tee "${OUT_DIR}/simulate-branch-a.json"

echo ""
echo "[7/9] sc prune (worked-example, --min-share-bps 1500)"
"${SC_CMD[@]}" prune \
  --run worked-example \
  --min-share-bps 1500 \
  --store "${STORE_DIR}"

echo ""
echo "[8/9] sc view (standalone XSS-safe HTML explorer)"
"${SC_CMD[@]}" view \
  --run worked-example \
  --out "${OUT_DIR}/worked-example-explorer.html" \
  --simulation "${OUT_DIR}/simulate-branch-a.json" \
  --store "${STORE_DIR}"

echo ""
echo "[9/9] sc experiment plan (policy validation without execution)"
"${SC_CMD[@]}" experiment plan "${MANIFEST_PATH}" \
  --now-utc 2026-06-01T00:00:00Z

echo ""
echo "Walkthrough completed cleanly!"
