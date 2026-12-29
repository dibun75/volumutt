#!/bin/sh
# Test 1. Usage: scripts/test-soak.sh UID-A UID-B [minutes]. The two outputs need separate clocks.
cd "$(dirname "$0")/.." || exit 1
log="$PWD/logs/soak-$(date +%Y%m%d-%H%M).csv"
echo "log: $log"
exec caffeinate -dis scripts/engine.sh soak --a "$1" --b "$2" --minutes "${3:-480}" --log "$log"
