#!/usr/bin/env bash
set -euo pipefail

libc=${1:-glibc}
suffix=x86_64-$libc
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
  aarch64-musl)
    [[ ${2:-} == --executor-only && $(uname -m) == aarch64 ]] || { echo "Expected native aarch64 and --executor-only" >&2; exit 1; }
    target=aarch64-unknown-linux-musl
    suffix=aarch64-musl
    export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=musl-gcc
    export CC_aarch64_unknown_linux_musl=musl-gcc
    atomic_flag=-mno-outline-atomics
    export CFLAGS_aarch64_unknown_linux_musl="${CFLAGS_aarch64_unknown_linux_musl:+$CFLAGS_aarch64_unknown_linux_musl }$atomic_flag"
    musl-gcc "$atomic_flag" -static -x c -o /dev/null - <<'C'
int main(void) {
    unsigned long long count = 0;
    unsigned char flag = 0;
    return __atomic_fetch_add(&count, 1, __ATOMIC_RELAXED)
        + __atomic_fetch_add(&flag, 1, __ATOMIC_RELAXED);
}
C
    ;;
  *) echo "Expected glibc, musl or aarch64-musl" >&2; exit 1 ;;
esac

if (( $# > 2 )) || [[ -n ${2:-} && $2 != --executor-only ]]; then
  echo "Usage: bash scripts/build-linux.sh [glibc|musl] [--executor-only]" >&2
  echo "       bash scripts/build-linux.sh aarch64-musl --executor-only (native aarch64)" >&2
  exit 1
fi
bins=(garcon-executor)
if [[ ${2:-} != --executor-only ]]; then
  [[ -f garcon-web.tar && -s garcon-web.tar ]] || { echo "Build the web app first with bun run build" >&2; exit 1; }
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
executable=garcon-executor-linux-$suffix
install -m755 "$bin/garcon-executor" "$stage/executor/$executable"
(cd "$stage/executor" && sha256sum "$executable" > "$executable.sha256")
if [[ $libc == aarch64-musl ]]; then
  install -m644 LICENSE "$stage/executor/LICENSE"
  tar -czf dist/smoke-aarch64-musl.tar.gz -C "$stage/executor" .
  exit 0
fi
rm -rf dist/rust-static-executor
mv "$stage/executor" dist/rust-static-executor
if [[ ${2:-} == --executor-only ]]; then exit 0; fi

bundle=$stage/bundle
for name in "${bins[@]}"; do install -Dm755 "$bin/$name" "$bundle/bin/$name"; done
install -Dm644 garcon-web.tar "$bundle/bin/garcon-web.tar"
(cd "$bundle" && find bin -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum > SHA256SUMS)
rm -rf dist/rust
mv "$bundle" dist/rust
