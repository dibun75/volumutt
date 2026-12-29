#!/bin/sh
# Test 5. You should hear a quiet hum that stops and comes back by itself, 20 times.
"$(dirname "$0")/engine.sh" kill --rounds "${1:-20}"
printf 'Did the hum stop AND come back every time? [y/n] '
read -r a
[ "$a" = y ] && echo "RESULT: passed by ear" || echo "RESULT: FAILED by ear"
