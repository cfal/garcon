#!/usr/bin/env bash
set -euo pipefail
shopt -s nullglob
projects=(native/src-tauri/gen/apple/*.xcodeproj)
test "${#projects[@]}" -eq 1
bash native/scripts/ios-preflight.sh
test ! -e "$CM_BUILD_DIR/native/artifacts/ios-export"
test ! -e "$CM_BUILD_DIR/native/artifacts/ios-release"
archives=(native/src-tauri/gen/apple/build/*.xcarchive)
test "${#archives[@]}" -eq 0
echo 'Initializing signing keychain'
keychain initialize >/dev/null 2>&1
echo 'Fetching App Store signing files'
app-store-connect fetch-signing-files "$BUNDLE_ID" \
  --platform UNIVERSAL --type IOS_APP_STORE --strict-match-identifier --create >/dev/null 2>&1
echo 'Installing signing certificates'
keychain add-certificates >/dev/null 2>&1
options="$HOME/export_options.plist"
echo 'Applying distribution profiles'
xcode-project use-profiles --project "${projects[0]}" \
  --export-options-plist "$options" \
  --custom-export-options='{"manageAppVersionAndBuildNumber":false}' >/dev/null 2>&1
echo 'Checking export options'
bun native/scripts/verify-ios-release.ts --options "$options"
config=$(printf '{"bundle":{"iOS":{"bundleVersion":"%s"}}}' "$PROJECT_BUILD_NUMBER")
bun run --cwd native tauri ios build --ci --target aarch64 --archive-only --config "$config"
archives=(native/src-tauri/gen/apple/build/*.xcarchive)
test "${#archives[@]}" -eq 1
bun native/scripts/ios-app.js
xcodebuild -exportArchive -archivePath "${archives[0]}" \
  -exportOptionsPlist "$options" -exportPath "$CM_BUILD_DIR/native/artifacts/ios-export"
