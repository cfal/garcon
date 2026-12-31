#!/usr/bin/env bash
set -euo pipefail
fail() {
  printf '%s\n' "$1" >&2
  exit 1
}
sha_re='^[a-f0-9]{40}$'
num_re='^[1-9][0-9]*$'
if [[ "${RELEASE_BRANCH:-}" != main ]]; then fail RELEASE_BRANCH; fi
if [[ "${BUNDLE_ID:-}" != com.garconcode.garcon ]]; then fail BUNDLE_ID; fi
if [[ ! "${APPROVED_SHA:-}" =~ $sha_re ]]; then fail APPROVED_SHA; fi
if [[ "${RELEASE_COMMIT:-}" != "$APPROVED_SHA" ]]; then fail RELEASE_COMMIT; fi
head_sha=$(git rev-parse HEAD 2>/dev/null) || fail HEAD
if [[ "$head_sha" != "$APPROVED_SHA" ]]; then fail HEAD; fi
dirty=$(git status --porcelain --untracked-files=normal 2>/dev/null) || fail DIRTY_WORKTREE
if [[ -n "$dirty" ]]; then fail DIRTY_WORKTREE; fi
if [[ -e native/ios/Garcon.xcodeproj || -e native/ios/build ]]; then fail STALE_APPLE_PROJECT; fi
if [[ ! "${APPROVED_BUILD_NUMBER:-}" =~ $num_re ]]; then fail APPROVED_BUILD_NUMBER; fi
if [[ "${RELEASE_BUILD_DIR:-}" != "$(pwd -P)" ]]; then fail RELEASE_BUILD_DIR; fi
