#!/usr/bin/env bash
set -euo pipefail

bin="$GITHUB_WORKSPACE/target/release"
chmod +x "$bin"/{garcon-server,garcon-controller,garcon-executor,garcon-cli,examples/ipc-restart-probe}
{
  echo "GARCON_TEST_RUST_CONTROLLER_BINARY=$bin/garcon-server"
  echo "GARCON_TEST_RUST_EXECUTOR_BINARY=$bin/garcon-executor"
  echo "GARCON_TEST_RUST_CLI_BINARY=$bin/garcon-cli"
  echo "GARCON_TEST_RUST_CLI_PROBE=$bin/examples/ipc-restart-probe"
  echo "GARCON_TEST_SUITE_LAUNCH_LOG=$RUNNER_TEMP/native-launches.log"
} >> "$GITHUB_ENV"
