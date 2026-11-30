#!/bin/sh
if [ "${1-}" = "--version" ]; then
  printf '%s\n' '1.999.0'
  exit 0
fi
printf '%s\n' 'Synthetic CLI startup failure' >&2
exit 71
