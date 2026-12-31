#!/usr/bin/env bash
set -euo pipefail
fail() {
  printf '%s\n' "$1" >&2
  exit 1
}
download() {
  local url=$1 expected=$2 output=$3
  curl -fsSL --proto '=https' --tlsv1.2 "$url" -o "$output"
  if ! printf '%s  %s\n' "$expected" "$output" | shasum -a 256 -c - >/dev/null; then
    fail TOOL_CHECKSUM
  fi
}
add_path() {
  export PATH="$1:$PATH"
  if [[ -n "${GITHUB_PATH:-}" ]]; then printf '%s\n' "$1" >> "$GITHUB_PATH"; fi
}
unset "${!APP_STORE_CONNECT_@}" CERTIFICATE_PRIVATE_KEY APPLE_DEVELOPMENT_TEAM
unset APPLE_API_KEY APPLE_API_ISSUER APPLE_API_KEY_PATH IOS_CERTIFICATE IOS_CERTIFICATE_PASSWORD IOS_MOBILE_PROVISION
xcode=$(xcodebuild -version)
sdk=$(xcrun --sdk iphoneos --show-sdk-version)
printf '%s\nSDK %s\n' "$xcode" "$sdk"
xcode_re='^Xcode ([0-9]+)([.]|$)'
sdk_re='^([0-9]+)([.][0-9]+)*$'
xcode_line=${xcode%%$'\n'*}
if [[ ! "$xcode_line" =~ $xcode_re || "${BASH_REMATCH[1]:-0}" -lt 27 ]]; then fail XCODE; fi
if [[ ! "$sdk" =~ $sdk_re || "${BASH_REMATCH[1]:-0}" -lt 27 ]]; then fail IPHONEOS_SDK; fi
tools=$(mktemp -d "${TMPDIR:-/var/tmp}/garcon-ios-release-tools.XXXXXX")
mkdir -p "$tools/downloads"
if [[ "$(bun --version 2>/dev/null || true)" != 1.4.3 ]]; then
  mkdir -p "$tools/bun"
  download https://github.com/oven-sh/bun/releases/download/bun-v1.4.3/bun-darwin-aarch64.zip 80afd4c069b46a6fa8f3ec520bebc750a7843e4a8d5b9583d29ad436c00a3403 "$tools/downloads/bun.zip"
  ditto -x -k "$tools/downloads/bun.zip" "$tools/bun"
  add_path "$tools/bun/bun-darwin-aarch64"
fi
if [[ "$(xcodegen --version 2>/dev/null || true)" != 'Version: 2.49.1' ]]; then
  mkdir -p "$tools/xcodegen"
  download https://github.com/yonaskolb/XcodeGen/releases/download/2.49.1/xcodegen.zip 85a9fc411a8d0c1679093b9cd56f6cc4d6b360758eb8a0819cc730e10730f63b "$tools/downloads/xcodegen.zip"
  ditto -x -k "$tools/downloads/xcodegen.zip" "$tools/xcodegen"
  add_path "$tools/xcodegen/xcodegen/bin"
fi
if [[ -n "${RELEASE_ENV:-}" ]]; then printf 'PATH=%s\n' "$PATH" >> "$RELEASE_ENV"; fi
if [[ "$(bun --version 2>/dev/null || true)" != 1.4.3 ]]; then fail BUN_VERSION; fi
if [[ "$(xcodegen --version 2>/dev/null || true)" != 'Version: 2.49.1' ]]; then fail XCODEGEN_VERSION; fi
bun install --frozen-lockfile
bun run release:check
bun run --cwd native test
bun native/scripts/ios-generate.ts
shopt -s nullglob
set -- native/ios/build/*.xcarchive
if [[ "$#" -ne 0 ]]; then fail STALE_ARCHIVE; fi
