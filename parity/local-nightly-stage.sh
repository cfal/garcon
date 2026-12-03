#!/usr/bin/env bash
# Runs from the repository root. The manifest and binaries belong to this checkout.
set -euo pipefail
export LC_ALL=C

sha=${1:?usage: local-nightly-stage.sh <full commit SHA> <diagnostics directory>}
out=${2:?missing diagnostics directory}
parity_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
dist=${GARCON_NIGHTLY_DIST_DIR:?set GARCON_NIGHTLY_DIST_DIR to the dist binaries}

if [[ ! "$sha" =~ ^[0-9a-f]{40}$ || "$(git rev-parse HEAD)" != "$sha" ]]; then
  echo "Nightly parity requires the checked-out commit's full SHA." >&2
  exit 2
fi

export GARCON_TEST_RUST_CONTROLLER_BINARY="$dist/garcon-server"
export GARCON_TEST_RUST_EXECUTOR_BINARY="$dist/garcon-executor"
export GARCON_TEST_RUST_CLI_BINARY="$dist/garcon-cli"
export GARCON_TEST_RUST_CLI_PROBE="$dist/examples/ipc-restart-probe"
if [[ ! -x "$GARCON_TEST_RUST_CLI_PROBE" ]]; then
  echo "Missing GARCON_TEST_RUST_CLI_PROBE at $GARCON_TEST_RUST_CLI_PROBE" >&2
  exit 2
fi
unset GARCON_TEST_RUST_COMBINED_BINARY GARCON_TEST_TRACE_DIR

mkdir -p -m 700 "$out"
out=$(cd -- "$out" && pwd)
export GARCON_PARITY_RAW_TRACES="${out}-captures"
bun "$parity_dir/cli.ts" traces evidence-files --lane local > "$out/all.txt"
sort "$parity_dir/local-restart-suites.txt" > "$out/restart.txt"
comm -23 "$out/all.txt" "$out/restart.txt" > "$out/server.txt"
if [[ -n "$(comm -13 "$out/all.txt" "$out/restart.txt")" ]]; then
  echo "Local restart manifest contains suites outside the Local inventory." >&2
  exit 2
fi

failed=0
for group in server restart; do
  report=nightly-local-$group.md
  manifest="$out/$group.txt"
  status=0
  bun "$parity_dir/cli.ts" suites --evidence "$sha" --lanes local \
    --left original,original,original --right rust,rust,rust \
    --allow-fixture-only --files-from "$manifest" --report "$report" > /dev/null 2> "$out/$group.stderr" || status=$?
  echo "Local parity ($group): $(wc -l < "$manifest") suites, runner exit $status"
  if ((status != 0)); then failed=1; fi

  first="$parity_dir/evidence/$sha/$report"
  if [[ ! -s "$first" ]]; then
    echo "Missing first Local parity report: $report" >&2
    tail -20 "$out/$group.stderr" >&2
    failed=1
    continue
  fi
  if ((status != 0)); then
    awk '/^(ERROR|ASSERTION|DIFFERS|FAILED BOTH|TRACE DIFFERS|TRACE STALE GOLDEN|STALE TRACE REGRESSION) / {
      print substr($0, 1, 240)
      if (++printed == 40) exit
    }' "$first"
  fi
  awk '/^STACK EVIDENCE local integration-tests\// {
    sub(/^integration-tests\//, "", $4)
    sub(/:$/, "", $4)
    print $4
  }' "$first" | sort > "$out/$group.completed.txt"
  if ! diff -u "$manifest" "$out/$group.completed.txt"; then failed=1; fi

  awk -F '; ' '
    /^STACK EVIDENCE local / {
      left = $4; sub(/^left=/, "", left); gsub(/:original/, "", left)
      right = $5; sub(/^right=/, "", right); gsub(/:rust/, "", right)
      if ($2 != "missing changed=none" || left != right ||
          $4 !~ /^left=(none|[a-z]+:original(,[a-z]+:original)*)$/ ||
          $5 !~ /^right=(none|[a-z]+:rust(,[a-z]+:rust)*)$/) print
    }
    /^(NO PAIRED LAUNCH|IN-PROCESS \(TypeScript only\)) .* Native: none$/ { print }
  ' "$first" > "$out/$group.roles.txt"
  if [[ -s "$out/$group.roles.txt" ]]; then
    head -40 "$out/$group.roles.txt"
    failed=1
  fi
done
exit "$failed"
