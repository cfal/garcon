#!/usr/bin/env bash
set -euo pipefail
umask 077
ulimit -c 0
export TMPDIR=/var/tmp PATH="/opt/homebrew/bin:/usr/local/bin:$PATH"
export APPROVED_SHA=$2 APPROVED_BUILD_NUMBER=$3 RELEASE_BUILD_ID=$4
export RELEASE_BUILD_DIR="$(pwd -P)" RELEASE_COMMIT="$(git rev-parse HEAD)"
export RELEASE_ENV="$RELEASE_BUILD_DIR/../release.env"
if ! [[ "$RELEASE_COMMIT" == "$APPROVED_SHA" ]]; then exit 1; fi
if ! git merge-base --is-ancestor "$APPROVED_SHA" origin/main; then exit 1; fi
case "$1" in
  prepare)
    if [[ -n "$(git status --porcelain --untracked-files=normal)" ]]; then exit 1; fi
    if [[ -e native/ios/Garcon.xcodeproj || -e native/ios/build ]]; then exit 1; fi
    if [[ ! "$APPROVED_BUILD_NUMBER" =~ ^[1-9][0-9]*$ ]]; then exit 1; fi
    (set -C; : > "$RELEASE_ENV")
    bash native/scripts/ios-prepare.sh
    ;;
  archive)
    if [[ -n "$(git status --porcelain --untracked-files=normal)" ]]; then exit 1; fi
    release_path=$(< "$RELEASE_ENV")
    if [[ $(wc -l < "$RELEASE_ENV") -ne 1 || "$release_path" != PATH=?* || "$release_path" == *$'\n'* ]]; then exit 1; fi
    export "$release_path"
    exec bun native/scripts/ios-seal.ts
    ;;
  *) exit 1 ;;
esac
