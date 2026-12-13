#!/usr/bin/env bash
set -euo pipefail
export CARGO_BUILD_JOBS=1
xcode=$(xcodebuild -version)
sdk=$(xcrun --sdk iphoneos --show-sdk-version)
printf '%s\nSDK %s\n' "$xcode" "$sdk"
xcode_re='^Xcode ([0-9]+)([.]|$)'
sdk_re='^([0-9]+)([.][0-9]+)*$'
[[ "$xcode" =~ $xcode_re ]] || exit 1
[[ "${BASH_REMATCH[1]:-0}" -ge 27 ]] || exit 1
[[ "$sdk" =~ $sdk_re ]] || exit 1
[[ "${BASH_REMATCH[1]:-0}" -ge 27 ]] || exit 1
if [[ "$(bun --version || true)" != 1.4.3 ]]; then
  tools=$(mktemp -d)
  curl -fsSL https://github.com/oven-sh/bun/releases/download/bun-v1.4.3/bun-darwin-aarch64.zip -o "$tools/bun.zip"
  ditto -x -k "$tools/bun.zip" "$tools"
  export PATH="$tools/bun-darwin-aarch64:${PATH:-}"
  if [[ -n "${CM_ENV:-}" ]]; then echo "PATH=$PATH" >> "$CM_ENV"; fi
fi
[[ "$(bun --version)" == 1.4.3 ]] || exit 1
channel=$(awk -F'"' '/^channel *=/ { print $2 }' rust-toolchain.toml)
rust=$(rustc --version)
[[ -n "$channel" && "$rust" == "rustc $channel "* ]] || exit 1
HOMEBREW_NO_AUTO_UPDATE=1 brew install xcodegen libimobiledevice
rustup target add aarch64-apple-ios
bun install --frozen-lockfile
bun run release:check
bun run --cwd native build
bun run --cwd native test
bun run --cwd native test:host
bun run --cwd native tauri ios init --ci --skip-targets-install
shopt -s nullglob
archives=(native/src-tauri/gen/apple/build/*.xcarchive)
test "${#archives[@]}" -eq 0 || exit 1
