#!/usr/bin/env bash
set -euo pipefail
sha_re='^[a-f0-9]{40}$'
num_re='^[1-9][0-9]*$'
[[ "${CM_BRANCH:-}" == main && "${BUNDLE_ID:-}" == com.garconcloud.garcon ]] || exit 1
[[ "${APPROVED_SHA:-}" =~ $sha_re ]] || exit 1
[[ "${CM_COMMIT:-}" == "${APPROVED_SHA:-}" && "$(git rev-parse HEAD)" == "${CM_COMMIT:-}" ]] || exit 1
[[ "${PROJECT_BUILD_NUMBER:-}" =~ $num_re ]] || exit 1
for key in APP_STORE_CONNECT_PRIVATE_KEY APP_STORE_CONNECT_KEY_IDENTIFIER APP_STORE_CONNECT_ISSUER_ID CERTIFICATE_PRIVATE_KEY APPLE_DEVELOPMENT_TEAM; do
  value="$(printenv "$key" || true)"
  [ -n "$value" ] || exit 1
done
