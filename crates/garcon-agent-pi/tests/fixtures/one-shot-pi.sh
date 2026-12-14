#!/bin/sh
[ "$HTTPS_PROXY" = http://proxy.example:3128 ] && [ "$https_proxy" = "$HTTPS_PROXY" ] || exit 81
[ "${HTTP_PROXY+x}${http_proxy+x}${ALL_PROXY+x}${all_proxy+x}" = "" ] || exit 82
[ "${NO_PROXY-unset}:${no_proxy-unset}" = : ] || exit 83
if [ "$1:$2:$3:$4:$5:$7:$8" != "--mode:text:--no-session:--no-tools:--model:--thinking:high" ]; then
    printf 'unexpected arguments\n' >&2
    exit 9
fi
if [ "$6" = "synthetic/failure" ]; then
    printf 'synthetic exit diagnostic\n' >&2
    exit 7
fi
printf 'echo:'
cat
