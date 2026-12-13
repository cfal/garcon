#!/usr/bin/env bash
set -euo pipefail
[[ "$CM_BRANCH" == main && "$BUNDLE_ID" == com.garconcloud.app ]]
[[ "$APPROVED_SHA" =~ ^[a-f0-9]{40}$ && "$CM_COMMIT" == "$APPROVED_SHA" && "$(git rev-parse HEAD)" == "$CM_COMMIT" ]]
[[ "$PROJECT_BUILD_NUMBER" =~ ^[1-9][0-9]*$ ]]
for key in APP_STORE_CONNECT_PRIVATE_KEY APP_STORE_CONNECT_KEY_IDENTIFIER APP_STORE_CONNECT_ISSUER_ID CERTIFICATE_PRIVATE_KEY APPLE_DEVELOPMENT_TEAM; do
  [[ -n "${!key:-}" ]]
done
