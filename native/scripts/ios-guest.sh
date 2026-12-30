#!/usr/bin/env bash
set -euo pipefail
umask 077
ulimit -c 0
export TMPDIR=/var/tmp PATH="/opt/homebrew/bin:/usr/local/bin:$PATH"
export APPROVED_SHA=$2 APPROVED_BUILD_NUMBER=$3 RELEASE_BUILD_ID=$4 BUNDLE_ID=com.garconcode.garcon
export RELEASE_BUILD_DIR="$(pwd -P)" RELEASE_COMMIT="$(git rev-parse HEAD)" RELEASE_BRANCH=main
export RELEASE_ENV="$RELEASE_BUILD_DIR/../release.env"
if ! [[ "$RELEASE_COMMIT" == "$APPROVED_SHA" ]]; then exit 1; fi
if ! git merge-base --is-ancestor "$APPROVED_SHA" origin/main; then exit 1; fi
case "$1" in
  prepare)
    bash native/scripts/ios-preflight.sh
    command -v pod >/dev/null
    command -v gem >/dev/null
    (set -C; : > "$RELEASE_ENV")
    bash native/scripts/ios-prepare.sh
    ;;
  archive)
    while IFS='=' read -r name value; do
      case "$name" in
        PATH|RUSTUP_HOME|CARGO_HOME) export "$name=$value" ;;
        *) exit 1 ;;
      esac
    done < "$RELEASE_ENV"
    exec bun native/scripts/ios-seal.ts
    ;;
  *) exit 1 ;;
esac
