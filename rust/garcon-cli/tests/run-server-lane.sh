#!/usr/bin/env bash
set -eu

backend="$1"
implementation="$2"
cd ../integration-tests

export GARCON_TEST_CONTROLLER=original
export GARCON_TEST_WORKER=original
export GARCON_TEST_EXECUTION_BACKEND="$backend"
export PATH="$PWD/node_modules/.bin:$PATH"
unset GARCON_TEST_RUST_CLI_BINARY
case "$implementation" in
  original) ;;
  rust) export GARCON_TEST_RUST_CLI_BINARY="$CARGO_TARGET_DIR/debug/garcon-cli" ;;
  *) printf 'Unknown CLI implementation: %s\n' "$implementation" >&2; exit 2 ;;
esac

label="$backend.$implementation"
out="${GARCON_CLI_TEST_RESULTS:-$HOME/tmp/agent-codex/cli-server-lanes}"
mkdir -p "$out"
status=0
if [[ "$backend" == in-process ]]; then
  files=(tests/server/garcon-cli*.test.ts tests/server/executor-cli*.test.ts)
else
  files=(
    tests/server/garcon-cli.test.ts tests/server/garcon-cli-add-row.test.ts
    tests/server/garcon-cli-export.test.ts tests/server/garcon-cli-fork.test.ts
    tests/server/garcon-cli-handoff.test.ts tests/server/garcon-cli-scripted-steer.test.ts
    tests/server/garcon-cli-search.test.ts tests/server/garcon-cli-tickets.test.ts
  )
fi
bun test --max-concurrency=1 --timeout=30000 --reporter=junit --reporter-outfile="$out/$label.xml" "${files[@]}" >"$out/$label.log" 2>&1 || status=$?
printf '%s: exit %s\n' "$label" "$status"
tail -n 14 "$out/$label.log"
exit "$status"
