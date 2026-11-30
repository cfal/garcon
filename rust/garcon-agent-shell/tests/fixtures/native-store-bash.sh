#!/bin/sh
# Leaves the caller's shell profiles and executable search path out of the recording.
HOME=${0%/*}
PATH=/bin:/usr/bin
export HOME PATH
unset BASH_ENV ENV
exec /bin/bash "$@"
