#!/bin/sh
printf '%s\n' "$0" "$@" "$PWD" "$HOME" "$CARGO_PKG_NAME"
echo diagnostic >&2
exit 17
