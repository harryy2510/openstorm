#!/bin/sh
if [ "$2" = retry ]; then echo success; exit 0; fi
/bin/sleep 60 &
echo "$$"
wait
