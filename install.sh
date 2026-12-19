#!/bin/sh
set -euf

die() {
  printf 'Garcon: %s\n' "$*" >&2
  exit 1
}

download() {
  curl -q -fsSL --proto '=https' --proto-redir '=https' --retry 3 "$1" > "$2" ||
    die "Could not download $1"
}

bundle_name() {
  case "$1" in *[!a-z0-9_.-]*) return 1 ;; esac
  printf '%s\n' "$1" | grep -Eq "^$version_pattern(-[0-9a-f]{8})?-(linux-x86_64-(glibc|musl)|darwin-arm64)-[0-9a-f]{64}$"
}

managed_bundle() (
  [ -d "$1" ] && [ ! -L "$1" ] && [ ! -L "$1/bin" ] || return 1
  name=$2
  cd "$1" || return 1
  release=${name#garcon-v}
  version=${release%%-*}
  build=${release#*-}
  case "$build" in
    linux-*|darwin-*)
      manifest='bundle-manifest.json'
      identity='"kind": "server-bundle"'
      set -- SHA256SUMS ;;
    *)
      manifest='canary-manifest.json'
      identity='"role": "controller"'
      set -- garcon-controller.sha256 garcon-executor.sha256 garcon-cli.sha256 ;;
  esac
  set -- "$@" "$manifest" LICENSE bin/garcon-web.tar bin/garcon-controller bin/garcon-executor bin/garcon-cli
  for file do
    [ -f "$file" ] && [ ! -L "$file" ] || return 1
  done
  grep -Fq "\"version\": \"$version\"" "$manifest" && grep -Fq "$identity" "$manifest" || return 1
  if [ "$manifest" = canary-manifest.json ]; then
    grep -Fq "\"commit\": \"${build%%-*}" "$manifest" || return 1
  fi
  find . -xdev -print > "$stage/files" || return 1
  [ "$(wc -l < "$stage/files")" -eq "$(( $# + 2 ))" ] || return 1
  printf '%s\n' "$@" > "$stage/owned"
)

local_storage() {
  case "$platform" in
    linux-*)
      df -PT "$versions" > "$stage/df" 2> "$stage/df-error" || return 1
      awk 'NR == 2 && $2 ~ /^(ext[234]|xfs|btrfs|f2fs|bcachefs|zfs|tmpfs|overlay)$/ && $3 ~ /^[0-9]+$/ { localfs = 1 }
           END { exit !localfs }' "$stage/df" || return 1 ;;
    darwin-*)
      df -lP "$versions" > "$stage/df" 2> "$stage/df-error" || return 1
      [ "$(wc -l < "$stage/df")" -ge 2 ] || return 1 ;;
  esac
  [ ! -s "$stage/df-error" ]
}

protected_paths() {
  case "$platform" in
    linux-*)
      [ -L /proc/self/exe ] || return 1
      awk '/(^|[ ,])hidepid=[^0, ]/ { exit 1 }
           { print $5 }
           END { if (!NR) exit 1 }' /proc/self/mountinfo 2>/dev/null || return 1
      for process in /proc/[0-9]*; do
        if [ -e "$process/exe" ] && path=$(readlink "$process/exe" 2>/dev/null); then
          printf '%s\n' "$path" || return 1
        elif [ -d "$process" ]; then
          if ! { IFS= read -r command < "$process/comm"; } 2>/dev/null; then
            [ ! -d "$process" ] && continue
            return 1
          fi
          case "$command" in garcon-*) return 1 ;; esac
        fi
      done ;;
    darwin-*)
      uid=$(id -u) && ps -axo uid=,ucomm= > "$stage/processes" || return 1
      awk -v uid="$uid" '$1 != uid && $2 ~ /^garcon-/ { exit 1 } END { if (!NR) exit 1 }' "$stage/processes" || return 1
      PATH="$PATH:/usr/sbin" lsof -nP -F n +D "$versions" > "$stage/open" 2> "$stage/lsof-error" || [ "$?" -eq 1 ] || return 1
      [ ! -s "$stage/lsof-error" ] && grep -Fq "/${target##*/}/bin/garcon-web.tar" "$stage/open" || return 1
      cat "$stage/open" ;;
  esac
}

prune_bundles() (
  export LC_ALL=C
  bundle_name "${prior##*/}" && [ ! -L "$prior" ] || return 1
  [ ! -L "$root" ] && [ ! -L "$root/versions" ] || return 1
  versions=$(cd -P "$root/versions" && pwd) || return 1
  set +f
  trap 'exit 1' HUP INT TERM
  for candidate in "$versions"/garcon-v*; do
    name=${candidate##*/}
    case "$name" in "${target##*/}"|"${prior##*/}") continue ;; esac
    bundle_name "$name" || continue
    if [ ! -f "$stage/protected" ]; then
      local_storage && protected_paths > "$stage/protected" || return 1
    fi
    awk -v path="/$name/" 'index($0 "/", path) { exit 1 }' "$stage/protected" || continue
    managed_bundle "$candidate" "$name" || continue
    [ "$(readlink "$root/current")" = "$target" ] || return 1
    retired=$(mktemp -d "$versions/.retiring.XXXXXXXX") || return 1
    trap 'if [ -d "$retired/bundle" ] && [ ! -e "$candidate" ] && [ ! -L "$candidate" ]; then
      mv "$move" "$retired/bundle" "$candidate"
    fi
    rmdir "$retired"' EXIT
    mv "$move" "$candidate" "$retired/bundle" || return 1
    protected_paths > "$stage/protected" || return 1
    awk -v path="/$name/" -v moved="/${retired##*/}/" 'index($0 "/", path) || index($0 "/", moved) { exit 1 }' "$stage/protected" || return 1
    [ "$(readlink "$root/current")" = "$target" ] || return 1
    managed_bundle "$retired/bundle" "$name" || return 1
    trap - EXIT
    while IFS= read -r file; do
      rm "$retired/bundle/$file" || return 1
    done < "$stage/owned"
    rmdir "$retired/bundle/bin" "$retired/bundle" "$retired" || return 1
  done
)

install_garcon() {
  usage='Usage: sh install.sh [--canary|stable|canary] [glibc|musl] (libc on Linux only)'
  channel=${1:-stable}
  releases=https://github.com/cfal/garcon/releases
  case "$channel" in
    -h|--help) [ "$#" -eq 1 ] || die "$usage"; echo "$usage"; exit 0 ;;
    stable) source=$releases/latest/download ;;
    canary|--canary) channel=canary; source=$releases/download/canary ;;
    *) die "$usage" ;;
  esac
  [ "$#" -le 2 ] || die "$usage"
  arch=$(uname -m)
  case "$(uname -s)-$arch" in
    Linux-x86_64)
      libc=${2:-}
      if [ -z "$libc" ]; then
        libc=glibc
        if ldd --version 2>&1 | grep -qi musl; then libc=musl; fi
      fi
      case "$libc" in glibc|musl) ;; *) die "$usage" ;; esac
      platform=linux-x86_64-$libc
      label="Linux x86-64 $libc"
      move=-Tf
      ;;
    Darwin-arm64)
      [ "$#" -le 1 ] || die 'The libc option is only supported on Linux.'
      platform=darwin-$arch
      label="macOS $arch"
      move=-hf
      ;;
    *) die 'Prebuilt bundles require Linux x86-64 or Apple Silicon macOS (arm64).' ;;
  esac

  root=${HOME:?}/.local/share/garcon
  bin=$HOME/.local/bin
  commands='garcon-controller garcon-executor garcon-cli'
  mkdir -p "$bin" "$root/versions"
  stage=$(mktemp -d "$root/.install.XXXXXXXX")
  trap 'rm -rf "$stage"' EXIT
  trap 'exit 1' HUP INT TERM
  mkdir "$root/.install.lock" 2>/dev/null || die "Could not acquire $root/.install.lock"
  trap 'rm -rf "$stage" || :; rmdir "$root/.install.lock" || :' EXIT
  for name in $commands; do
    if [ -e "$bin/$name" ] || [ -L "$bin/$name" ]; then
      [ "$(readlink "$bin/$name")" = "$root/current/bin/$name" ] ||
        die "Refusing to replace $bin/$name"
    fi
  done
  prior=
  if [ -e "$root/current" ] || [ -L "$root/current" ]; then
    prior=$(readlink "$root/current") || die "Refusing to replace $root/current"
    case "$prior" in
      "$root/versions/"*/*) die "Refusing to replace $root/current" ;;
      "$root/versions/garcon-"*) ;;
      *) die "Refusing to replace $root/current" ;;
    esac
  fi

  download "$source/SHA256SUMS" "$stage/SHA256SUMS"
  version_pattern='garcon-v[0-9]+[.][0-9]+[.][0-9]+'
  pattern=$version_pattern
  if [ "$channel" = canary ]; then pattern=$pattern'-[0-9a-f]{8}'; fi
  matches=$(LC_ALL=C grep -E "^[0-9a-f]{64}  $pattern-${platform}[.]tar[.]gz$" "$stage/SHA256SUMS") ||
    die "No $label bundle available for $channel."
  # shellcheck disable=SC2086 # Splits the validated fields to reject multiple matches.
  set -- $matches
  [ "$#" -eq 2 ] || die "Ambiguous $channel checksums for $label."
  digest=$1
  archive=$2
  if [ "$channel" = stable ]; then
    version=${archive#garcon-}
    source=$releases/download/${version%%-*}
  fi

  target=$root/versions/${archive%.tar.gz}-$digest
  [ ! -L "$target" ] || die "Refusing to install through $target"
  bundle=$target
  if [ ! -d "$bundle" ]; then
    echo "Downloading $archive"
    download "$source/$archive" "$stage/archive"
    case "$platform" in
      darwin-*) actual=$(shasum -a 256 < "$stage/archive") ;;
      *) actual=$(sha256sum < "$stage/archive") ;;
    esac
    [ "${actual%% *}" = "$digest" ] || die "Checksum mismatch for $archive"
    mkdir "$stage/bundle"
    tar -xzf "$stage/archive" -C "$stage/bundle"
    bundle=$stage/bundle
    if [ "$channel" = stable ]; then bundle=$bundle/${archive%.tar.gz}; fi
  fi
  for name in $commands; do
    if [ ! -f "$bundle/bin/$name" ] || [ ! -x "$bundle/bin/$name" ] || [ -L "$bundle/bin/$name" ]; then
      die "Missing executable bin/$name"
    fi
  done
  web=$bundle/bin/garcon-web.tar
  if [ ! -f "$web" ] || [ ! -s "$web" ] || [ -L "$web" ] || [ -L "$bundle/bin" ] || [ -e "$bundle/web" ]; then
    die 'Missing web app'
  fi
  if [ "$bundle" != "$target" ]; then mv "$move" "$bundle" "$target"; fi

  for name in $commands; do
    if [ ! -L "$bin/$name" ]; then ln -s "$root/current/bin/$name" "$bin/$name"; fi
  done
  if [ "$prior" != "$target" ]; then
    ln -s "$target" "$stage/current"
    mv "$move" "$stage/current" "$root/current"
    if [ -n "$prior" ]; then
      prune_bundles 3< "$target/bin/garcon-web.tar" || printf 'Garcon: Could not safely clean up older bundles.\n' >&2
    fi
  fi
  echo "Installed ${archive%.tar.gz} ($channel)"
  case ":${PATH}:" in
    *:"$bin":*) ;;
    *) echo "export PATH=\"\$HOME/.local/bin:\$PATH\"" ;;
  esac
  echo 'garcon-controller --project-base-dir ~/repos'
}

install_garcon "$@"
