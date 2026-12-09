#!/bin/sh
cd "$(dirname "$0")" || exit 1
printf '%s\n' "$1" >> calls
# The wait outlasts every test bound, so only the test releases a held probe;
# the cap only reaps one orphaned by a killed run.
wait_for_release() {
  for _ in $(seq 1 1500); do
    test -f hold || return 0
    sleep 0.01
  done
  exit 1
}
case "$1" in
  --version) test "$GEMINI_API_KEY" = synthetic-key ;;
  models)
    wait_for_release
    if test -f fail-models; then
      printf 'Error: Please sign in to view available models.\n' >&2
      exit 1
    fi
    printf '%s\tModel\n' "$(cat model)" ;;
  acp)
    read -r initialize || exit 1
    if test -f no-auth; then
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"authMethods":[]}}'
      read -r initialized || :
      exit 0
    fi
    printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
    read -r authenticate || exit 1
    case "$authenticate" in
      *'"methodId":"agent-platform"'*) printf agent-platform > method ;;
    esac
    printf 'authenticate\n' >> calls
    wait_for_release
    if test -f auth-error; then
      printf '{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"%s"}}\n' "$(cat auth-error)"
    else
      printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{}}'
      read -r initialized || :
    fi ;;
esac
