#!/bin/sh
# Test 4. Join the call first. Usage: scripts/test-call.sh [zoom|chrome|BUNDLE-ID] [minutes]
case "${1:-chrome}" in
  zoom) app=us.zoom.xos ;;
  chrome) app=com.google.Chrome ;;
  *) app=$1 ;;
esac
exec "$(dirname "$0")/engine.sh" call --app "$app" --minutes "${2:-30}"
