#!/bin/sh
printf '%s' "$0" > invoked
exec /usr/bin/python3 "$@"
