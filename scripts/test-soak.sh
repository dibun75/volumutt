#!/bin/sh
# Test 1. Usage: scripts/test-soak.sh UID-A UID-B [minutes]. The two outputs need separate clocks. Both test apps play
# to UID-A by themselves, so the second one has to cross from one clock to the other. The Mac stays awake until the end.
cd "$(dirname "$0")/.." || exit 1
log="$PWD/logs/soak-$(date +%Y%m%d-%H%M).csv"
echo "log: $log"
exec caffeinate -is scripts/engine.sh soak --source "$1" --a "$1" --b "$2" --minutes "${3:-480}" --log "$log"
