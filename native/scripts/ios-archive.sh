#!/usr/bin/env bash
set -euo pipefail
fail() {
  printf 'Failed: %s\n' "$1" >&2
  exit 1
}
private_step() {
  local name=$1
  shift
  if ! "$@" >/dev/null 2>&1; then fail "$name"; fi
}
shopt -s nullglob
set -- native/src-tauri/gen/apple/*.xcodeproj
if [[ "$#" -ne 1 ]]; then fail XCODE_PROJECT; fi
project=$1
if [[ -z "${CM_BUILD_DIR:-}" || -e "$CM_BUILD_DIR/native/artifacts/ios-export" || -e "$CM_BUILD_DIR/native/artifacts/ios-release" ]]; then fail ARTIFACT_DESTINATION; fi
set -- native/src-tauri/gen/apple/build/*.xcarchive
if [[ "$#" -ne 0 ]]; then fail STALE_ARCHIVE; fi
if [[ "${CHECK_LATEST_TESTFLIGHT:-false}" == true ]]; then
  if ! latest=$(app-store-connect get-latest-testflight-build-number "$APP_STORE_CONNECT_APP_ID" --platform IOS 2>/dev/null); then fail TESTFLIGHT_BUILD_LOOKUP; fi
  if [[ ! "$latest" =~ ^[0-9]+$ ]] || (( latest >= APPROVED_BUILD_NUMBER )); then fail TESTFLIGHT_BUILD_NUMBER; fi
fi
printf 'Initializing signing keychain\n'
private_step KEYCHAIN_INIT keychain initialize
fetch_args=(fetch-signing-files "$BUNDLE_ID" --platform UNIVERSAL --type IOS_APP_STORE --strict-match-identifier)
if [[ "${ALLOW_SIGNING_CREATE:-false}" == true ]]; then fetch_args+=(--create); fi
printf 'Fetching App Store signing files\n'
private_step SIGNING_FILES app-store-connect "${fetch_args[@]}"
printf 'Installing signing certificates\n'
private_step CERTIFICATES keychain add-certificates
options="$HOME/export_options.plist"
printf 'Applying distribution profiles\n'
private_step PROFILES xcode-project use-profiles --project "$project" --export-options-plist "$options" --custom-export-options='{"manageAppVersionAndBuildNumber":false}'
export -n APP_STORE_CONNECT_PRIVATE_KEY APP_STORE_CONNECT_KEY_IDENTIFIER APP_STORE_CONNECT_ISSUER_ID CERTIFICATE_PRIVATE_KEY 2>/dev/null || true
unset APP_STORE_CONNECT_PRIVATE_KEY APP_STORE_CONNECT_KEY_IDENTIFIER APP_STORE_CONNECT_ISSUER_ID CERTIFICATE_PRIVATE_KEY
printf 'Checking export options\n'
bun native/scripts/verify-ios-release.ts --options "$options"
config=$(printf '{"bundle":{"iOS":{"bundleVersion":"%s"}}}' "$APPROVED_BUILD_NUMBER")
if ! bun run --cwd native tauri ios build --ci --target aarch64 --archive-only --config "$config"; then fail ARCHIVE; fi
set -- native/src-tauri/gen/apple/build/*.xcarchive
if [[ "$#" -ne 1 ]]; then fail ARCHIVE_COUNT; fi
archive=$1
bun native/scripts/ios-app.js
bun native/scripts/ios-device.ts
if ! xcodebuild -exportArchive -archivePath "$archive" -exportOptionsPlist "$options" -exportPath "$CM_BUILD_DIR/native/artifacts/ios-export"; then fail EXPORT; fi
