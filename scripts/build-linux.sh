#!/usr/bin/env bash
set -euo pipefail

libc=${1:-glibc}
case "$libc" in
  glibc)
    target=x86_64-unknown-linux-gnu
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS='-C target-feature=+crt-static --cfg getrandom_backend="linux_getrandom"'
    ;;
  musl)
    target=x86_64-unknown-linux-musl
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=musl-gcc
    export CC_x86_64_unknown_linux_musl=musl-gcc
    ;;
  *) echo "Expected glibc or musl" >&2; exit 1 ;;
esac

if (( $# > 2 )) || [[ -n ${2:-} && $2 != --executor-only ]]; then
  echo "Usage: bash scripts/build-linux.sh [glibc|musl] [--executor-only]" >&2
  exit 1
fi
executor_bins=(garcon-executor garcon-monty-worker)
bins=("${executor_bins[@]}")
if [[ ${2:-} != --executor-only ]]; then
  test -f web/build/index.html || { echo "Build the web app first with bun run build" >&2; exit 1; }
  bins+=(garcon-controller garcon-cli)
fi
args=()
for name in "${bins[@]}"; do args+=(--bin "$name"); done
cargo build --locked --profile dist --target "$target" "${args[@]}"

bin=${CARGO_TARGET_DIR:-target}/$target/dist
for name in "${bins[@]}"; do
  headers=$(readelf -lW -dW "$bin/$name")
  if grep -Eq '^[[:space:]]*INTERP[[:space:]]|\(NEEDED\)' <<< "$headers"; then
    echo "$name has an ELF interpreter or a shared library dependency" >&2
    exit 1
  fi
done

mkdir -p dist
stage=$(mktemp -d dist/.linux-XXXXXXXX)
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/executor"
for name in "${executor_bins[@]}"; do
  executable=$name-linux-x86_64-$libc
  install -m755 "$bin/$name" "$stage/executor/$executable"
  (cd "$stage/executor" && sha256sum "$executable" > "$executable.sha256")
done
rm -rf dist/rust-static-executor
mv "$stage/executor" dist/rust-static-executor
if [[ ${2:-} == --executor-only ]]; then exit 0; fi

bundle=$stage/bundle
for name in "${bins[@]}"; do install -Dm755 "$bin/$name" "$bundle/bin/$name"; done
install -Dm755 "$bin/garcon-cli" "$bundle/bin/garcon-cli-only/garcon-cli"
mkdir "$bundle/web"
cp -R web/build "$bundle/web/"
rm -f "$bundle/web/build/.garcon-build-input-hash"
(cd "$bundle" && find bin web -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum > SHA256SUMS)
rm -rf dist/rust
mv "$bundle" dist/rust
