#!/usr/bin/env bash
set -euo pipefail

case "$(uname -s)" in
  Linux) other=nobody ;;
  Darwin) other=_www ;;
  *) echo 'The two-account IPC test requires Linux or macOS' >&2; exit 1 ;;
esac
owner=${GARCON_IPC_TEST_OWNER:-$(id -un)}
owner_uid=$(id -u "$owner")
other_uid=$(id -u "$other")
[[ $owner_uid != 0 && $other_uid != 0 && $owner_uid != "$other_uid" ]]

# Bash 3.2 treats an empty "$@" as unset under nounset.
binary=$(cargo test --locked -p garcon-ipc --lib --no-run --message-format=json ${1+"$@"} | bun -e '
  const matches = (await Bun.stdin.text()).trim().split("\n").map(JSON.parse)
    .filter(row => row.reason === "compiler-artifact" && row.target.name === "garcon_ipc"
      && row.profile.test && row.executable);
  if (matches.length !== 1) throw new Error("Expected exactly one garcon-ipc libtest executable");
  console.log(matches[0].executable);
')
log=$(mktemp)
trap 'rm -f -- "$log"' EXIT
sudo -n /usr/bin/env \
  GARCON_IPC_OWNER_UID="$owner_uid" GARCON_IPC_OWNER_GID="$(id -g "$owner")" \
  GARCON_IPC_OTHER_UID="$other_uid" GARCON_IPC_OTHER_GID="$(id -g "$other")" \
  "$binary" --exact unix::tests::accounts::real_accounts_and_namespace --ignored --nocapture \
  2>&1 | tee "$log"
grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log"
