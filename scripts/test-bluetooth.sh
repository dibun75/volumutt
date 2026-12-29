#!/bin/sh
# Test 2. Connect the headset first, then follow the prompts.
cd "$(dirname "$0")" || exit 1
uid=$("../build/Volumutt Engine.app/Contents/MacOS/volumutt-engine" devices | grep -E ', (blue|blea)$' | head -1 | sed 's/.*  \[\(.*\)\]  .*/\1/')
[ -n "$uid" ] || { echo "No Bluetooth output found. Connect the headset and run this again."; exit 1; }
exec ./engine.sh recover --unplug "$uid" --rounds "${1:-20}"
