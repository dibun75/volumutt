#!/bin/sh
# Test 2. Connect the headset first, then follow the prompts. This never touches Bluetooth itself: you disconnect the
# headset by putting it in its case, and the script only watches.
cd "$(dirname "$0")" || exit 1
uid=$("../build/Volumutt Engine.app/Contents/MacOS/volumutt-engine" devices | grep -E ', (blue|blea)$' | head -1 | sed 's/.*  \[\(.*\)\]  .*/\1/')
[ -n "$uid" ] || { echo "No Bluetooth output found. Connect the headset and run this again."; exit 1; }
exec ./engine.sh recover --unplug "$uid" --rounds "${1:-20}"
