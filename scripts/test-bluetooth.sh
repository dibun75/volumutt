#!/bin/sh
# Test 2. Usage: scripts/test-bluetooth.sh [rounds] [name]. Connect the headset first, then follow the prompts.
# This never touches Bluetooth itself: you disconnect the headset by putting it in its case, and the script only watches.
cd "$(dirname "$0")" || exit 1
name=${2:-AirPods}
pkill -f "volumutt-engine recover --unplug" # an earlier run of this test that is still playing
found=$("../build/Volumutt Engine.app/Contents/MacOS/volumutt-engine" devices | grep -E ', (blue|blea)$' | grep -F "$name")
if [ "$(printf '%s' "$found" | grep -c .)" -ne 1 ]; then
  echo "Need exactly one connected Bluetooth output called '$name'. Connected now:"
  "../build/Volumutt Engine.app/Contents/MacOS/volumutt-engine" devices | grep -E ', (blue|blea)$' || echo "  none"
  exit 1
fi
uid=$(printf '%s' "$found" | sed 's/.*  \[\(.*\)\]  .*/\1/')
echo "Watching:$(printf '%s' "$found" | sed 's/^[* ]*/ /; s/  \[.*//')"
exec ./engine.sh recover --unplug "$uid" --rounds "${1:-10}"
