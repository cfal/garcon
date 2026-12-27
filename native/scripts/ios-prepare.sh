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
export -n APP_STORE_CONNECT_PRIVATE_KEY APP_STORE_CONNECT_KEY_IDENTIFIER APP_STORE_CONNECT_ISSUER_ID CERTIFICATE_PRIVATE_KEY APPLE_DEVELOPMENT_TEAM ALLOW_SIGNING_CREATE 2>/dev/null || true
unset APP_STORE_CONNECT_PRIVATE_KEY APP_STORE_CONNECT_KEY_IDENTIFIER APP_STORE_CONNECT_ISSUER_ID CERTIFICATE_PRIVATE_KEY APPLE_DEVELOPMENT_TEAM ALLOW_SIGNING_CREATE
xcode=$(xcodebuild -version)
sdk=$(xcrun --sdk iphoneos --show-sdk-version)
printf '%s\nSDK %s\n' "$xcode" "$sdk"
xcode_re='^Xcode ([0-9]+)([.]|$)'
sdk_re='^([0-9]+)([.][0-9]+)*$'
if [[ ! "$xcode" =~ $xcode_re || "${BASH_REMATCH[1]:-0}" -lt 27 ]]; then fail XCODE; fi
if [[ ! "$sdk" =~ $sdk_re || "${BASH_REMATCH[1]:-0}" -lt 27 ]]; then fail IPHONEOS_SDK; fi
tools=$(mktemp -d "${TMPDIR:-/tmp}/garcon-ios-release-tools.XXXXXX")
mkdir -p "$tools/downloads"
if [[ "$(bun --version 2>/dev/null || true)" != 1.4.3 ]]; then
  mkdir -p "$tools/bun"
  download https://github.com/oven-sh/bun/releases/download/bun-v1.4.3/bun-darwin-aarch64.zip 80afd4c069b46a6fa8f3ec520bebc750a7843e4a8d5b9583d29ad436c00a3403 "$tools/downloads/bun.zip"
  ditto -x -k "$tools/downloads/bun.zip" "$tools/bun"
  add_path "$tools/bun/bun-darwin-aarch64"
fi
channel=$(awk -F'"' '/^channel *=/ { print $2 }' rust-toolchain.toml)
if [[ -z "$channel" ]]; then fail RUST_VERSION; fi
rust=$(rustc --version 2>/dev/null || true)
installed_rust_home=false
if [[ "$rust" != "rustc $channel "* ]]; then
  export RUSTUP_HOME="$tools/rustup"
  export CARGO_HOME="$tools/cargo"
  mkdir -p "$RUSTUP_HOME" "$CARGO_HOME"
  download https://static.rust-lang.org/rustup/archive/1.29.3/aarch64-apple-darwin/rustup-init 63752a1919a3a4793173ec70f8f212621a7ce38ba6a246095984482f4de20f9f "$tools/rustup-init"
  chmod 755 "$tools/rustup-init"
  "$tools/rustup-init" -y --no-modify-path --profile minimal --default-toolchain "$channel" >/dev/null
  add_path "$CARGO_HOME/bin"
  installed_rust_home=true
fi
if [[ "$(xcodegen --version 2>/dev/null || true)" != 'Version: 2.49.1' ]]; then
  mkdir -p "$tools/xcodegen"
  download https://github.com/yonaskolb/XcodeGen/releases/download/2.49.1/xcodegen.zip 85a9fc411a8d0c1679093b9cd56f6cc4d6b360758eb8a0819cc730e10730f63b "$tools/downloads/xcodegen.zip"
  ditto -x -k "$tools/downloads/xcodegen.zip" "$tools/xcodegen"
  add_path "$tools/xcodegen/xcodegen/bin"
fi
if [[ "$installed_rust_home" == true ]]; then
  if [[ -n "${CM_ENV:-}" ]]; then printf 'RUSTUP_HOME=%s\nCARGO_HOME=%s\n' "$RUSTUP_HOME" "$CARGO_HOME" >> "$CM_ENV"; fi
  if [[ -n "${GITHUB_ENV:-}" ]]; then printf 'RUSTUP_HOME=%s\nCARGO_HOME=%s\n' "$RUSTUP_HOME" "$CARGO_HOME" >> "$GITHUB_ENV"; fi
  sysroot=$(rustc --print sysroot 2>/dev/null) || fail RUST_SYSROOT
  if [[ -z "$sysroot" ]]; then fail RUST_SYSROOT; fi
  add_path "$sysroot/bin"
fi
if [[ -n "${CM_ENV:-}" ]]; then printf 'PATH=%s\n' "$PATH" >> "$CM_ENV"; fi
if [[ "$(bun --version 2>/dev/null || true)" != 1.4.3 ]]; then fail BUN_VERSION; fi
if [[ "$(xcodegen --version 2>/dev/null || true)" != 'Version: 2.49.1' ]]; then fail XCODEGEN_VERSION; fi
rust=$(rustc --version 2>/dev/null || true)
if [[ "$rust" != "rustc $channel "* ]]; then fail RUST_VERSION; fi
rustup target add aarch64-apple-ios
bun install --frozen-lockfile
bun run release:check
bun run --cwd native build
bun run --cwd native test
bun run --cwd native test:host
if ! command -v pod >/dev/null 2>&1; then fail POD_MISSING; fi
if ! command -v gem >/dev/null 2>&1; then fail GEM_MISSING; fi
init_path=$PATH
if ! command -v idevicesyslog >/dev/null 2>&1; then
  mkdir -p "$tools/init-only"
  printf '#!/bin/sh\nexit 1\n' > "$tools/init-only/idevicesyslog"
  chmod 755 "$tools/init-only/idevicesyslog"
  init_path="$tools/init-only:$PATH"
fi
PATH="$init_path" bun run --cwd native tauri ios init --ci --skip-targets-install
privacy=native/src-tauri/gen/apple/Sources/garcon-native/PrivacyInfo.xcprivacy
if [[ ! -d native/src-tauri/gen/apple/Sources/garcon-native ]]; then fail PRIVACY_DESTINATION; fi
cp native/src-tauri/PrivacyInfo.xcprivacy "$privacy"
plutil -lint "$privacy" >/dev/null
xcodegen generate --spec native/src-tauri/gen/apple/project.yml
shopt -s nullglob
set -- native/src-tauri/gen/apple/build/*.xcarchive
if [[ "$#" -ne 0 ]]; then fail STALE_ARCHIVE; fi
