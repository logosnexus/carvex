#!/usr/bin/env bash
# Lazare release gate (harness.md §4.2; supersedes the old guide-v2 header).
#
# Every command must succeed before a change is considered done.  Optional
# tools or prerequisites that are not installed are reported as SKIPPED with a
# reason; record SKIPPED items in docs/PROGRESS.md.  The gate must pass on a
# clean checkout without root.  Run from anywhere: the script changes to the
# repo root.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

# Keep the failing command visible in CI annotations even when the command's
# own output does not start with FAIL/XPASS (cargo, Python checks, perf, dist).
trap 'rc=$?; echo "GATE FAILED at line $LINENO: $BASH_COMMAND"; exit "$rc"' ERR

echo "== cargo fmt =="
cargo fmt --all -- --check

echo "== clippy =="
cargo clippy --all-targets --all-features --locked -- -D warnings

echo "== clippy size and argument limits (H-22) =="
cargo clippy --lib --locked -- -D clippy::too_many_lines -D clippy::too_many_arguments

# An item-level allow overrides the -D flags above, so the lint alone cannot
# keep the H-22 closure (no too_many_arguments allow) from eroding: H-44 and
# H-56 each added some and the gate stayed green (D-124). Fail on the attribute.
echo "== no too_many_arguments allow (H-22) =="
if grep -rn --include='*.rs' 'allow(clippy::too_many_arguments' src tests examples fuzz/fuzz_targets; then
    echo "FAIL: replace the allow with a parameter struct (H-22)"
    exit 1
fi

# The engine never prints (D-126): every byte of terminal output goes through
# src/ui. The clippy deny on print_stdout/print_stderr covers the macros; this
# also catches a direct handle to stdout/stderr, which that lint does not see.
echo "== presentation boundary (D-126) =="
if grep -rnE --include='*.rs' '\b(println|eprintln|print|eprint|dbg)!\s*[(\[{]|\b(std::)?io::(stderr|stdout)\(\)' src | grep -v '^src/ui/'; then
    echo "FAIL: print through crate::ui, not directly (D-126)"
    exit 1
fi

# A10/H-45: numeric-cast lints are advisory until the staged cleanup of
# pre-Part-R code is complete (D-95). They must never fail the gate, and the
# count is printed so a regression is visible in the log.
echo "== clippy numeric casts (A10, advisory) =="
cast_log="$(mktemp)"
cargo clippy --all-targets --all-features --locked --message-format=short -- \
    -W clippy::cast_possible_truncation \
    -W clippy::cast_sign_loss \
    -W clippy::cast_possible_wrap >"$cast_log" 2>&1 || true
cast_count="$(grep -cE 'warning: casting|warning: casting between' "$cast_log" || true)"
echo "A10 ADVISORY: ${cast_count:-0} numeric cast warning(s); not gated"
rm -f "$cast_log"

echo "== tests =="
cargo test --all-features --locked

echo "== docs =="
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked

echo "== actionlint =="
if command -v actionlint >/dev/null; then
    actionlint .github/workflows/*.yml
else
    echo "SKIPPED actionlint (not installed)"
fi

echo "== cargo-deny =="
if command -v cargo-deny >/dev/null; then
    cargo deny check
else
    echo "SKIPPED cargo-deny (not installed)"
fi

echo "== cargo-audit =="
if command -v cargo-audit >/dev/null; then
    cargo audit
else
    echo "SKIPPED cargo-audit (not installed)"
fi

echo "== MSRV =="
bash scripts/check-msrv.sh

echo "== release build =="
cargo build --release --locked

echo "== docs check (G9) =="
python3 bench/render_docs.py --check --lazare target/release/lazare

echo "== status labels (H-31) =="
python3 scripts/check_status.py

echo "== performance gate (G8) =="
python3 scripts/perf_gate.py --lazare target/release/lazare

echo "== Part O performance gate (H-46) =="
if python3 -c "import PIL" >/dev/null 2>&1; then
    python3 scripts/perf_gate_o.py --lazare target/release/lazare --self-check
else
    echo "SKIPPED Part O O-SYNTH (Pillow not installed); image scenarios below still SKIP without LAZARE_BENCH_E01"
    python3 scripts/perf_gate_o.py --lazare target/release/lazare
fi

echo "== coverage (G5) =="
if cargo llvm-cov --version >/dev/null 2>&1; then
    scripts/coverage.sh "${LAZARE_COVERAGE_MIN:-70}"
else
    echo "SKIPPED coverage (cargo-llvm-cov not installed)"
fi

echo "== fuzz smoke (G5) =="
if command -v cargo-fuzz >/dev/null 2>&1 && cargo +nightly fuzz --version >/dev/null 2>&1; then
    scripts/fuzz.sh "${LAZARE_FUZZ_SECONDS:-60}"
else
    echo "SKIPPED fuzz smoke (cargo-fuzz or nightly toolchain not installed)"
fi

echo "== review repro runner tests =="
python3 scripts/test_review_repro.py

echo "== review repro =="
NTFS_IMG=bench/images/all-deleted_ntfs.img
FAT32_IMG=bench/images/all-deleted_fat32.img
if [ ! -f "$NTFS_IMG" ] || [ ! -f "$FAT32_IMG" ]; then
    if command -v mkfs.vfat >/dev/null && command -v mkntfs >/dev/null; then
        python3 bench/make_images.py >/dev/null 2>&1 || echo "SKIPPED bench image generation (make_images.py failed)"
    else
        echo "SKIPPED bench image generation (mkfs.vfat/mkntfs missing)"
    fi
fi
# Work dir under target/ (the 967 MB /tmp tmpfs is too small for R8's 125 MiB
# image plus carved output).
REPRO_WORK="$(mktemp -d -p target)"
trap 'rm -rf "$REPRO_WORK"' EXIT
# D-143 (LZ-11): X06 needs the panic-injection seam, which only a
# `test-hooks` build has; the release binary must not honour it (X06b).
cargo build --locked --features test-hooks --target-dir target/hooks
REPRO_ARGS=(--lazare target/release/lazare --lazare-hooks target/hooks/debug/lazare
            --corpus bench/corpus
            --workdir "$REPRO_WORK" --assert --xfail scripts/repro_xfail.txt)
if [ "${LAZARE_REQUIRE_IMAGES:-0}" = 1 ]; then
    REPRO_ARGS+=(--require-all)
fi
if [ -f "$NTFS_IMG" ]; then
    REPRO_ARGS+=(--ntfs-image "$NTFS_IMG")
else
    echo "SKIPPED R7 NTFS fallback (bench image missing)"
fi
if [ -f "$FAT32_IMG" ]; then
    REPRO_ARGS+=(--fat32-image "$FAT32_IMG")
else
    echo "SKIPPED R8 S1 multipart (bench image missing)"
fi
python3 scripts/review_repro.py "${REPRO_ARGS[@]}"

echo "== declared-size scan plans (X08b/X26) =="
python3 scripts/repro_x08b.py --lazare target/release/lazare
python3 scripts/repro_x26.py --lazare target/release/lazare

echo "== golden (G7) =="
if [ -f "bench/images/all-deleted_fat32.json" ]; then
    python3 scripts/golden.py --lazare target/release/lazare
else
    echo "SKIPPED golden (bench images missing)"
fi

echo "== benchmark smoke =="
if python3 -c "import json, hashlib" >/dev/null 2>&1; then
    if ! python3 bench/run_benchmark.py --smoke; then
        echo "SKIPPED benchmark smoke (failed; see output above)"
        echo "GATE INCOMPLETE (smoke skipped)"
        exit 1
    fi
else
    echo "SKIPPED benchmark smoke (python deps missing)"
fi

echo "== dist (R2-04) =="
bash scripts/check_dist.sh

echo "GATE GREEN"
