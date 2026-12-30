#!/usr/bin/env bash
set -euo pipefail
fail() {
  printf 'Failed: %s\n' "$1" >&2
  exit 1
}
umask 077
unset "${!APP_STORE_CONNECT_@}" CERTIFICATE_PRIVATE_KEY
unset APPLE_API_KEY APPLE_API_ISSUER APPLE_API_KEY_PATH IOS_CERTIFICATE IOS_CERTIFICATE_PASSWORD IOS_MOBILE_PROVISION
if [[ "${RELEASE_BUILD_DIR:-}" != "$(pwd -P)" ]]; then fail RELEASE_BUILD_DIR; fi
if [[ ! "${APPROVED_BUILD_NUMBER:-}" =~ ^[1-9][0-9]*$ ]]; then fail APPROVED_BUILD_NUMBER; fi
if [[ -z "${APPLE_DEVELOPMENT_TEAM:-}" || -z "${IOS_PROVISIONING_PROFILE_UUID:-}" ]]; then fail SIGNING_INPUTS; fi
shopt -s nullglob
set -- native/src-tauri/gen/apple/*.xcodeproj
if [[ "$#" -ne 1 || ! -d "$1" ]]; then fail XCODE_PROJECT; fi
for path in native/artifacts/ios-export native/artifacts/ios-release; do
  if [[ -e "$path" || -L "$path" ]]; then fail ARTIFACT_DESTINATION; fi
done
set -- native/src-tauri/gen/apple/build/*.xcarchive
if [[ "$#" -ne 0 ]]; then fail STALE_ARCHIVE; fi
bun native/scripts/ios-manual-signing.ts
options=native/src-tauri/gen/apple/export_options.plist
printf 'Checking export options\n'
bun native/scripts/verify-ios-release.ts --options "$options"
config=$(printf '{"bundle":{"iOS":{"bundleVersion":"%s"}}}' "$APPROVED_BUILD_NUMBER")
umask 022
if ! bun run --cwd native tauri ios build --ci --target aarch64 --archive-only --config "$config"; then fail ARCHIVE; fi
set -- native/src-tauri/gen/apple/build/*.xcarchive
if [[ "$#" -ne 1 ]]; then fail ARCHIVE_COUNT; fi
archive=$1
bun native/scripts/ios-app.js
bun native/scripts/ios-device.ts
if ! xcodebuild -exportArchive -archivePath "$archive" -exportOptionsPlist "$options" -exportPath "$RELEASE_BUILD_DIR/native/artifacts/ios-export"; then fail EXPORT; fi
exec bun native/scripts/verify-ios-release.ts
