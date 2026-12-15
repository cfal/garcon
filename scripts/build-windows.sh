#!/usr/bin/env bash
set -euo pipefail

[[ $# == 1 && $1 == windows-x64 && -s garcon-web.tar ]] || { echo "Expected windows-x64 and a prebuilt garcon-web.tar" >&2; exit 1; }
[[ ! -e dist/smoke-windows-x64 ]] || { echo "Windows stage already exists" >&2; exit 1; }
target=x86_64-pc-windows-msvc
rustc -vV | grep -Fx "host: $target"
bins=(garcon-controller garcon-executor garcon-cli)
args=()
for name in "${bins[@]}"; do args+=(--bin "$name"); done
cargo build --locked --profile dist --target "$target" "${args[@]}"
mkdir -p dist
stage=$(mktemp -d dist/.windows-XXXXXXXX)
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/bin"
for name in "${bins[@]}"; do
  cp "${CARGO_TARGET_DIR:-target}/$target/dist/$name.exe" "$stage/bin/"
done
cp garcon-web.tar "$stage/bin/"
(cd "$stage" && find bin -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum -b |
  awk '{ sub(/\r$/, ""); printf "%s  %s\n", $1, substr($0, 67) }' > SHA256SUMS)
mv "$stage" dist/smoke-windows-x64
