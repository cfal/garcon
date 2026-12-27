#!/usr/bin/env bash
set -euo pipefail
fail() {
  printf '%s\n' "$1" >&2
  exit 1
}
sha_re='^[a-f0-9]{40}$'
num_re='^[1-9][0-9]*$'
if [[ "${CM_BRANCH:-}" != main ]]; then fail CM_BRANCH; fi
if [[ "${BUNDLE_ID:-}" != com.garconcode.garcon ]]; then fail BUNDLE_ID; fi
if [[ ! "${APPROVED_SHA:-}" =~ $sha_re ]]; then fail APPROVED_SHA; fi
if [[ ! "${CM_COMMIT:-}" =~ $sha_re || "${CM_COMMIT:-}" != "${APPROVED_SHA:-}" ]]; then fail CM_COMMIT; fi
head_sha=$(git rev-parse HEAD 2>/dev/null) || fail HEAD
if [[ ! "$head_sha" =~ $sha_re || "$head_sha" != "$CM_COMMIT" ]]; then fail HEAD; fi
dirty=$(git status --porcelain --untracked-files=normal 2>/dev/null) || fail DIRTY_WORKTREE
if [[ -n "$dirty" ]]; then fail DIRTY_WORKTREE; fi
if [[ -e native/src-tauri/gen/apple ]]; then fail STALE_APPLE_PROJECT; fi
if [[ ! "${APPROVED_BUILD_NUMBER:-}" =~ $num_re ]]; then fail APPROVED_BUILD_NUMBER; fi
if [[ "${CHECK_LATEST_TESTFLIGHT:-false}" == true && ! "${APP_STORE_CONNECT_APP_ID:-}" =~ $num_re ]]; then fail APP_STORE_CONNECT_APP_ID; fi
for key in APP_STORE_CONNECT_PRIVATE_KEY APP_STORE_CONNECT_KEY_IDENTIFIER APP_STORE_CONNECT_ISSUER_ID CERTIFICATE_PRIVATE_KEY APPLE_DEVELOPMENT_TEAM; do
  if [[ -z "${!key:-}" ]]; then fail "$key"; fi
done
