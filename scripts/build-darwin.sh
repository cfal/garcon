#!/usr/bin/env bash
set -euo pipefail

[[ $(uname -s)-$(uname -m) == Darwin-arm64 ]] || { echo 'Expected macOS on Apple Silicon' >&2; exit 1; }
[[ -s garcon-web.tar ]] || { echo 'Build the web app first with bun run build' >&2; exit 1; }

cargo build --locked --profile dist --bin garcon-controller --bin garcon-executor --bin garcon-cli

mkdir -p dist
stage=$(mktemp -d dist/.darwin-XXXXXXXX)
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/bundle/bin" "$stage/executor"
for name in garcon-controller garcon-executor garcon-cli; do
  binary="$stage/bundle/bin/$name"
  install -m755 "${CARGO_TARGET_DIR:-target}/dist/$name" "$binary"
  [[ $(lipo -archs "$binary") == arm64 ]]
  codesign --verify --strict "$binary"
  otool -L "$binary" | awk 'NR > 1 && $1 !~ /^\/(usr\/lib|System\/Library)\// { print "Unexpected library:", $1; exit 1 }'
done
install -m644 garcon-web.tar "$stage/bundle/bin/garcon-web.tar"
(cd "$stage/bundle" && shasum -a 256 bin/* > SHA256SUMS)
executor=garcon-executor-darwin-arm64
cp "$stage/bundle/bin/garcon-executor" "$stage/executor/$executor"
(cd "$stage/executor" && shasum -a 256 "$executor" > "$executor.sha256")
rm -rf dist/rust dist/darwin-executor
mv "$stage/bundle" dist/rust
mv "$stage/executor" dist/darwin-executor
