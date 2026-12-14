#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Agent 370: format, lint, test, allocation-guard and benchmark the
# isolated dynamics kernels without touching the Cargo workspace.
#
# Usage: scripts/dynamics370/run-kernel-checks.sh [--no-bench] [OUT_DIR]
# Uses whatever `rustc`, `rustfmt` and `clippy-driver` are first on PATH;
# CI pins Rust 1.97.0 and the log records the versions actually used.
set -euo pipefail

bench=1
if [[ "${1:-}" == "--no-bench" ]]; then
    bench=0
    shift
fi
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
out="${1:-$root/target/dynamics370}"
mkdir -p "$out"
kernel="$root/crates/daw-engine/src/effects/dynamics370"
harness="$root/scripts/dynamics370"
log="$out/kernel-checks.log"
: >"$log"

step() {
    printf '\n== %s\n$ %s\n' "$1" "${*:2}" | tee -a "$log"
    "${@:2}" 2>&1 | tee -a "$log"
}

{
    echo "date: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "head: $(git -C "$root" rev-parse HEAD 2>/dev/null || echo unknown)"
    rustc --version
    rustfmt --version
    clippy-driver --version
    uname -srm
    grep -m1 'model name' /proc/cpuinfo || true
    nproc
} | tee -a "$log"

# Every kernel source must be reachable from the harness root, so a file
# outside the module tree cannot silently escape the checks below.
for file in "$kernel"/*.rs; do
    name="$(basename "$file" .rs)"
    [[ "$name" == "mod" ]] && continue
    grep -qE "^(pub(\(crate\))? )?mod $name;" "$kernel/mod.rs" \
        || { echo "unreferenced kernel file: $file" | tee -a "$log"; exit 1; }
done

step "rustfmt --check (kernels)" rustfmt --edition 2024 --check "$kernel/mod.rs"
step "rustfmt --check (harness)" rustfmt --edition 2024 --check "$harness/rt_guard.rs" \
    "$harness/bench.rs" "$harness/characterise.rs"
step "clippy, kernels as library" clippy-driver --edition 2024 --crate-type lib -D warnings \
    "$kernel/mod.rs" -o "$out/libdynamics370.rlib"
step "clippy, kernels with tests" clippy-driver --edition 2024 --test -D warnings \
    "$kernel/mod.rs" -o "$out/clippy-kernel-tests"
step "clippy, allocation guard" clippy-driver --edition 2024 --test -D warnings \
    "$harness/rt_guard.rs" -o "$out/clippy-rt-guard"
step "clippy, bench" clippy-driver --edition 2024 -D warnings \
    "$harness/bench.rs" -o "$out/clippy-bench"
step "build bench (release)" rustc --edition 2024 -C opt-level=3 \
    "$harness/bench.rs" -o "$out/bench"
step "clippy, characterise" clippy-driver --edition 2024 -D warnings \
    "$harness/characterise.rs" -o "$out/clippy-characterise"
step "build characterise (release)" rustc --edition 2024 -C opt-level=3 \
    "$harness/characterise.rs" -o "$out/characterise"
step "build kernel tests (debug, overflow checks)" rustc --edition 2024 --test \
    -C debug-assertions=on -C overflow-checks=on "$kernel/mod.rs" -o "$out/kernel-tests-debug"
step "build kernel tests (release)" rustc --edition 2024 --test -C opt-level=3 \
    "$kernel/mod.rs" -o "$out/kernel-tests-release"
step "build allocation guard (release)" rustc --edition 2024 --test -C opt-level=3 \
    "$harness/rt_guard.rs" -o "$out/rt-guard"
step "kernel tests (debug)" "$out/kernel-tests-debug"
step "kernel tests (release)" "$out/kernel-tests-release"
step "allocation guard (release)" "$out/rt-guard" rt::
step "measured acceptance values (release)" "$out/characterise"
if [[ "$bench" == 1 ]]; then
    step "cpu per instance (release)" "$out/bench"
fi
echo "kernel checks passed; log: $log" | tee -a "$log"
