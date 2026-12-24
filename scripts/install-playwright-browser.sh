#!/usr/bin/env bash
set -euo pipefail

browser="${1:?Usage: install-playwright-browser.sh <browser>}"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
integration="$root/integration-tests"
node_bin="$(command -v node)"
playwright_cli="$integration/node_modules/playwright/cli.js"
mirrors_file="${APT_MIRRORS_FILE:-/etc/apt/apt-mirrors.txt}"

install_deps() {
  sudo env PATH="$PATH" HOME=/root timeout -k 10s "$1" "$node_bin" "$playwright_cli" install-deps "$browser"
}

if ! install_deps 120s; then
  echo "::warning::System dependencies for $browser failed or timed out after 120s; switching apt mirror and retrying"
  tmp_mirrors="$(mktemp)"
  if [ -f "$mirrors_file" ]; then
    grep -v 'azure\.archive\.ubuntu\.com' "$mirrors_file" > "$tmp_mirrors" || true
    sudo cp "$tmp_mirrors" "$mirrors_file"
  fi
  rm -f "$tmp_mirrors"
  lock_deadline=$((SECONDS + 60))
  until sudo dpkg --configure -a; do
    if [ "$SECONDS" -ge "$lock_deadline" ]; then
      echo "::error::dpkg database lock is still held after 60s; cannot retry $browser system dependencies" >&2
      exit 1
    fi
    sleep 2
  done
  install_deps 360s
fi

(cd "$integration" && bunx playwright install "$browser")
