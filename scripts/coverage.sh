#!/usr/bin/env bash
# Measure line coverage with cargo-llvm-cov (gate G5).
# Usage: scripts/coverage.sh [minimum-line-percentage]
# The default floor matches CI and scripts/gate.sh (70%).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MIN="${1:-70}"
OUT="$ROOT/bench/results/coverage"
mkdir -p "$OUT"
cd "$ROOT"

cargo llvm-cov --all-features --locked \
    --lcov --output-path "$OUT/lcov.info" \
    --fail-under-lines "$MIN" \
    2>&1 | tee "$OUT/coverage.log"

printf 'COVERAGE COMPLETE: minimum %s%% lines\n' "$MIN"
