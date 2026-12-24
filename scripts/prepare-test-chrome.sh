#!/usr/bin/env bash
set -euo pipefail

chrome="$(command -v google-chrome)" || { echo "::error::Missing google-chrome for executor browser tests" >&2; exit 1; }
if [ ! -x "$chrome" ]; then
  echo "::error::google-chrome is not executable: $chrome" >&2
  exit 1
fi

profile="$(mktemp -d)"
trap 'rm -rf "$profile" 2>/dev/null || true' EXIT
if ! timeout -k 5s 120s "$chrome" --headless --no-sandbox --disable-gpu --no-first-run --no-default-browser-check "--user-data-dir=$profile" --dump-dom about:blank >/dev/null; then
  echo "::error::Chrome did not start headlessly within 120s: $chrome" >&2
  exit 1
fi

echo "GARCON_TEST_BROWSER_EXECUTABLE=$chrome" >> "$GITHUB_ENV"
