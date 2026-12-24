#!/bin/sh
# Answers the latest-version lookup, and removes itself once the marker next to
# the tools directory exists, so the update run that follows cannot start it.
here=${0%/*}
echo "$@" >> "$here/../npm.log"
case "$1" in
  view)
    if [ -e "$here/../vanish" ]; then rm -f "$0"; fi
    echo '"2.1.300"' ;;
  install) echo 'added 1 package' ;;
esac
