#!/usr/bin/env bash
# Native smoke stage: nine provider-free Local suites, original against Rust/Rust, strict traces required.
#
# Run from the repository root after the release or dist build:
#   bash parity/native-smoke-stage.sh
# Binaries are read from $GARCON_SMOKE_RELEASE_DIR (default: target/release under the repository root).
# The stage fails on any assertion failure, trace difference, stale golden, partial stack, missing golden
# or incomplete run. The runner's full output is kept in a log whose path is printed.
set -uo pipefail

smoke_release=${GARCON_SMOKE_RELEASE_DIR:-$PWD/target/release}
smoke_suites=(
  tests/server/shell-command-surrogate.test.ts
  tests/server/shell-review-regressions.test.ts
  tests/server/chat-lifecycle.test.ts
  tests/server/provider-failures.test.ts
  tests/server/shell-continuity.test.ts
  tests/server/garcon-child-results.test.ts
  tests/server/delegated-start-progress.test.ts
  tests/server/lazy-native-sessions.test.ts
  tests/server/shell-authoring.test.ts
)

smoke_fail() { echo "native smoke: $1"; exit 2; }
[ -f parity/cli.ts ] || smoke_fail "run from the repository root (parity/cli.ts not found in $PWD)"
for smoke_bin in garcon-server garcon-executor garcon-cli; do
  [ -x "$smoke_release/$smoke_bin" ] || smoke_fail "missing binary $smoke_release/$smoke_bin"
done
export GARCON_TEST_RUST_CLI_PROBE=$smoke_release/examples/ipc-restart-probe
[ -x "$GARCON_TEST_RUST_CLI_PROBE" ] || smoke_fail "missing GARCON_TEST_RUST_CLI_PROBE at $GARCON_TEST_RUST_CLI_PROBE"
# Shell goldens hold dash's diagnostic under the /usr/bin/sh spelling; another sh would fail every Shell trace.
smoke_sh=$(command -v sh || true)
smoke_sh_real=$(readlink -f "$smoke_sh" 2>/dev/null || true)
[ "$smoke_sh" = /usr/bin/sh ] && [ "$(basename "$smoke_sh_real")" = dash ] \
  || smoke_fail "setup: sh must be /usr/bin/sh resolving to dash for the Shell goldens (found ${smoke_sh:-none} -> ${smoke_sh_real:-none})"

# The measured environment: Rust controller, executor and CLI from the same profile directory,
# no combined binary, no raw trace retention. The runner sets backend, controller and worker per side.
export CARGO_TARGET_DIR=${smoke_release%/*}
export GARCON_TEST_RUST_CONTROLLER_BINARY=$smoke_release/garcon-server
export GARCON_TEST_RUST_EXECUTOR_BINARY=$smoke_release/garcon-executor
export GARCON_TEST_RUST_CLI_BINARY=$smoke_release/garcon-cli
unset GARCON_TEST_RUST_COMBINED_BINARY GARCON_PARITY_RAW_TRACES
unset GARCON_TEST_CONTROLLER GARCON_TEST_WORKER GARCON_TEST_EXECUTION_BACKEND

smoke_log=$(mktemp "${TMPDIR:-/tmp}/native-smoke.XXXXXX.log")
smoke_start=$(date +%s)
echo "native smoke: bun $(bun --version), binaries $smoke_release, ${#smoke_suites[@]} suites, log $smoke_log"
bun parity/cli.ts suites --lanes local --left original,original,original --right rust,rust,rust \
  --require-traces "${smoke_suites[@]}" > "$smoke_log" 2>&1
smoke_code=$?
smoke_seconds=$(( $(date +%s) - smoke_start ))

# Per-suite summary from the runner's detail lines.
smoke_bad=0
for smoke_suite in "${smoke_suites[@]}"; do
  smoke_name=integration-tests/$smoke_suite
  smoke_count() { grep -E "$1" "$smoke_log" | grep -cF "$smoke_name" ; }
  smoke_asserts=$(smoke_count '^(DIFFERS|ASSERTION|FAILED BOTH|ERROR) ')
  smoke_traces=$(smoke_count '^(TRACE DIFFERS|MOVED TRACE REGRESSION|STALE TRACE REGRESSION) ')
  # The runner reports a stale golden once per side; count titles.
  smoke_stale=$(grep -E '^TRACE STALE GOLDEN ' "$smoke_log" | grep -F "$smoke_name ::" \
    | sed -E 's/ \((left|right)\): golden recorded.*$//' | sort -u | wc -l)
  smoke_partial=$(grep -F "STACK EVIDENCE local $smoke_name:" "$smoke_log" | grep -vc 'missing changed=none')
  smoke_ran=$(grep -cF "STACK EVIDENCE local $smoke_name:" "$smoke_log")
  if [ "$smoke_ran" -eq 0 ]; then smoke_state='NOT RUN'
  elif [ $((smoke_asserts + smoke_traces + smoke_stale + smoke_partial)) -eq 0 ]; then smoke_state=equal
  else smoke_state=differing; fi
  [ "$smoke_state" = equal ] || smoke_bad=1
  printf '  %-48s %-9s assertions=%s trace-differences=%s stale=%s partial=%s\n' "${smoke_suite#tests/server/}" \
    "$smoke_state" "$smoke_asserts" "$smoke_traces" "$smoke_stale" "$smoke_partial"
done

# 4096 characters preserve scalar values and long paths without dumping large frames.
echo "native smoke: details (first 40 lines; 4096 characters for the first trace difference per title, otherwise 240):"
awk '
  /^(DIFFERS|ASSERTION|FAILED BOTH|ERROR|TRACE DIFFERS|MOVED TRACE REGRESSION|STALE TRACE REGRESSION|TRACE STALE GOLDEN|PARTIAL|NO PAIRED LAUNCH|IN-PROCESS) |^Missing golden traces|^error/ {
    full = 0
    if (/^(TRACE DIFFERS|MOVED TRACE REGRESSION|STALE TRACE REGRESSION) / && match($0, / \((left|right)\)( \$|: remove the listed divergence at )/)) {
      title = substr($0, 1, RSTART - 1)
      sub(/^(TRACE DIFFERS|MOVED TRACE REGRESSION|STALE TRACE REGRESSION) /, "", title)
      full = !seen[title]++
    }
    line = "    " $0
    print substr(line, 1, full ? 4096 : 240)
    if (++lines == 40) exit
  }
' "$smoke_log"
grep -E '^\| local \|' "$smoke_log" | head -1 | sed 's/^/    runner row: /'
if [ "$smoke_code" -ne 0 ] || [ "$smoke_bad" -ne 0 ]; then
  echo "native smoke: FAILED in ${smoke_seconds}s (runner exit $smoke_code)"
  exit 1
fi
echo "native smoke: passed in ${smoke_seconds}s"
exit 0
