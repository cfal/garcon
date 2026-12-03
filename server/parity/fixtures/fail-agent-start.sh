#!/bin/sh
if [ "${1-}" = "--version" ]; then
  printf '%s\n' '1.999.0'
  exit 0
fi
if [ "${0##*/}" = droid ] && [ "${1-}" = exec ]; then
  # EOF fences the exit behind a completed prompt write on both stacks.
  received=
  while IFS= read -r line || [ -n "$line" ]; do
    received=1
  done
  [ -n "$received" ] || exit 72
fi
if [ "${0##*/}" = pi ] && [ "${1-}" = --mode ] && [ "${2-}" = rpc ]; then
  # Pi keeps stdin open; one complete RPC line proves its first write arrived.
  IFS= read -r request && [ -n "$request" ] || exit 72
fi
case "${0##*/}:${1-}" in
  agy:acp|cursor-agent:acp)
    # Close stdout after initialize arrives, before the process or stdin closes.
    IFS= read -r request && [ -n "$request" ] || exit 72
    printf '%s\n' 'Synthetic CLI startup failure' >&2
    exec 1>&-
    while IFS= read -r request; do :; done
    exit 71
    ;;
esac
printf '%s\n' 'Synthetic CLI startup failure' >&2
exit 71
