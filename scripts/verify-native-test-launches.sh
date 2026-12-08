#!/usr/bin/env bash
set -euo pipefail

fail() {
  echo "::error::$*" >&2
  exit 1
}

log=${GARCON_TEST_SUITE_LAUNCH_LOG:?Missing native test launch log path}
test -r "$log" || fail "No launch receipts at $log"
! grep -q ':original$' "$log" || fail "A test launched the original stack"
grep -q '^controller:rust$' "$log" || fail "No Rust controller launch was recorded"
case "${GARCON_TEST_EXECUTION_BACKEND:-in-process}" in
  remote-controller-dials|remote-executor-dials)
    grep -q '^worker:rust$' "$log" || fail "No Rust worker launch was recorded"
    ;;
esac
