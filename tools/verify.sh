#!/usr/bin/env bash
# Local Linux verification. Run stages serially and preserve each exit status.
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
export RUST_TEST_THREADS="${RUST_TEST_THREADS:-1}"
for count in "$CARGO_BUILD_JOBS" "$RUST_TEST_THREADS"; do
    case "$count" in
        1|2) ;;
        *) echo 'Set build jobs and test threads to 1 or 2.' >&2; exit 2 ;;
    esac
done
if [[ -z ${DISPLAY:-} && -z ${WAYLAND_DISPLAY:-} ]]; then
    echo 'Full verification requires a graphical session for the window tests and smoke run.' >&2
    exit 2
fi
stage=0
run() {
    stage=$((stage + 1))
    local start=$SECONDS status
    printf '\n[%d] %s\n' "$stage" "$*"
    if "$@"; then
        printf 'PASS [%d] %ds\n' "$stage" "$((SECONDS - start))"
    else
        status=$?
        printf 'FAIL [%d] %ds (exit %d): %s\n' "$stage" "$((SECONDS - start))" "$status" "$*" >&2
        exit "$status"
    fi
}
run git diff --check HEAD
run python3 tools/check_public_tree.py
run python3 tools/check_layers.py
run cargo fmt --all -- --check
run cargo clippy --locked --workspace --all-targets -- -D warnings
run cargo clippy --locked -p bol-world --features leveldb-storage --all-targets -- -D warnings
run cargo test --locked --workspace
run cargo test --locked -p bol-world --features leveldb-storage
run cargo build --locked --workspace
run cargo build --locked -p bol-world --features leveldb-storage
run cargo run --locked -q -p bol-client -- --frames 5
printf '\nPassed all %d stages in %ds.\n' "$stage" "$SECONDS"
