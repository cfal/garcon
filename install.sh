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

install_garcon() {
  usage='Usage: sh install.sh [--canary|stable|canary] [glibc|musl]'
  channel=${1:-stable}
  releases=https://github.com/cfal/garcon/releases
  case "$channel" in
    -h|--help) [ "$#" -eq 1 ] || die "$usage"; echo "$usage"; exit 0 ;;
    stable) source=$releases/latest/download ;;
    canary|--canary) channel=canary; source=$releases/download/canary ;;
    *) die "$usage" ;;
  esac
  [ "$#" -le 2 ] || die "$usage"
  [ "$(uname -s)-$(uname -m)" = Linux-x86_64 ] || die 'Prebuilt bundles require Linux x86-64.'
  libc=${2:-}
  if [ -z "$libc" ]; then
    libc=glibc
    if ldd --version 2>&1 | grep -qi musl; then libc=musl; fi
  fi
  case "$libc" in glibc|musl) ;; *) die "$usage" ;; esac

  root=${HOME:?}/.local/share/garcon
  bin=$HOME/.local/bin
  commands='garcon-controller garcon-executor garcon-cli'
  for name in $commands; do
    if [ -e "$bin/$name" ] || [ -L "$bin/$name" ]; then
      [ "$(readlink "$bin/$name")" = "$root/current/bin/$name" ] ||
        die "Refusing to replace $bin/$name"
    fi
  done
  if [ -e "$root/current" ] || [ -L "$root/current" ]; then
    case "$(readlink "$root/current")" in
      "$root/versions/garcon-"*) ;;
      *) die "Refusing to replace $root/current" ;;
    esac
  fi

  mkdir -p "$bin" "$root/versions"
  stage=$(mktemp -d "$root/.install.XXXXXXXX")
  trap 'rm -rf "$stage"' EXIT
  trap 'exit 1' HUP INT TERM
  download "$source/SHA256SUMS" "$stage/SHA256SUMS"
  if [ "$channel" = stable ]; then
    pattern='garcon-v[0-9]+[.][0-9]+[.][0-9]+-linux-x86_64'
  else
    pattern='garcon-v[0-9]+[.][0-9]+[.][0-9]+-[0-9a-f]{8}-linux-x86_64'
  fi
  matches=$(LC_ALL=C grep -E "^[0-9a-f]{64}  $pattern-${libc}[.]tar[.]gz$" "$stage/SHA256SUMS") ||
    die "No Linux x86-64 $libc bundle available for $channel."
  # shellcheck disable=SC2086 # Splits the validated fields to reject multiple matches.
  set -- $matches
  [ "$#" -eq 2 ] || die "Ambiguous $channel checksums for $libc."
  digest=$1
  archive=$2
  if [ "$channel" = stable ]; then
    version=${archive#garcon-}
    source=$releases/download/${version%%-linux-*}
  fi

  target=$root/versions/${archive%.tar.gz}-$digest
  bundle=$target
  if [ ! -d "$bundle" ]; then
    echo "Downloading $archive"
    download "$source/$archive" "$stage/archive"
    actual=$(sha256sum < "$stage/archive")
    [ "${actual%% *}" = "$digest" ] || die "Checksum mismatch for $archive"
    mkdir "$stage/bundle"
    tar -xzf "$stage/archive" -C "$stage/bundle"
    bundle=$stage/bundle
    if [ "$channel" = stable ]; then bundle=$bundle/${archive%.tar.gz}; fi
  fi
  for name in $commands; do
    [ -f "$bundle/bin/$name" ] && [ -x "$bundle/bin/$name" ] || die "Missing executable bin/$name"
  done
  [ -f "$bundle/bin/garcon-web.tar" ] && [ -s "$bundle/bin/garcon-web.tar" ] && [ ! -e "$bundle/web" ] || die 'Missing web app'
  if [ "$bundle" != "$target" ]; then mv -T "$bundle" "$target"; fi

  for name in $commands; do
    if [ ! -L "$bin/$name" ]; then ln -s "$root/current/bin/$name" "$bin/$name"; fi
  done
  ln -s "$target" "$stage/current"
  mv -Tf "$stage/current" "$root/current"
  echo "Installed ${archive%.tar.gz} ($channel)"
  case ":${PATH}:" in
    *:"$bin":*) ;;
    *) echo "export PATH=\"\$HOME/.local/bin:\$PATH\"" ;;
  esac
  echo 'garcon-controller --project-base-dir ~/repos'
}

install_garcon "$@"
