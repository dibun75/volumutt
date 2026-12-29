#!/bin/sh
# Runs the built engine as its own app and waits for it. Usage: scripts/engine.sh COMMAND ...
cd "$(dirname "$0")/.." || exit 1
mkdir -p logs
out=$(mktemp logs/run.XXXXXX)
tail -f "$out" & t=$!
trap 'kill $t 2>/dev/null; rm -f "$out"' EXIT
open -n -W --stdout "$out" --stderr "$out" "build/Volumutt Engine.app" --args "$@"
sleep 0.5
