#!/bin/sh
echo "$0"
/bin/sh -c 'echo ready; while [ ! -f release ]; do /bin/sleep 0.05; done; echo "$PATH"'
