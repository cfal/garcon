#!/usr/bin/env bash
set -euo pipefail
fail() {
  printf 'Failed: %s\n' "$1" >&2
  exit 1
}
umask 077
unset "${!APP_STORE_CONNECT_@}" CERTIFICATE_PRIVATE_KEY
unset APPLE_API_KEY APPLE_API_ISSUER APPLE_API_KEY_PATH IOS_CERTIFICATE IOS_CERTIFICATE_PASSWORD IOS_MOBILE_PROVISION
if [[ -z "${APPLE_DEVELOPMENT_TEAM:-}" || -z "${IOS_PROVISIONING_PROFILE_UUID:-}" ]]; then fail SIGNING_INPUTS; fi
for path in native/artifacts/ios-export native/artifacts/ios-release native/ios/build/Garcon.xcarchive; do
  if [[ -e "$path" || -L "$path" ]]; then fail ARTIFACT_DESTINATION; fi
done
bun native/scripts/ios-manual-signing.ts
options=native/ios/export_options.plist
printf 'Checking export options\n'
bun native/scripts/verify-ios-release.ts --options "$options"
umask 022
if ! xcodebuild archive -project native/ios/Garcon.xcodeproj -scheme Garcon -configuration release \
  -destination 'generic/platform=iOS' -archivePath native/ios/build/Garcon.xcarchive \
  CURRENT_PROJECT_VERSION="$APPROVED_BUILD_NUMBER"; then fail ARCHIVE; fi
if ! xcodebuild -exportArchive -archivePath native/ios/build/Garcon.xcarchive -exportOptionsPlist "$options" -exportPath "$RELEASE_BUILD_DIR/native/artifacts/ios-export"; then fail EXPORT; fi
exec bun native/scripts/verify-ios-release.ts
