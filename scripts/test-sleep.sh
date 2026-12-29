#!/bin/sh
# Test 3. Puts this Mac to sleep and wakes it again, 20 times (about 20 minutes). Save your work first.
# Asks for your password once: only an administrator may schedule a wake-up.
cd "$(dirname "$0")" || exit 1
rounds=${1:-20}
sudo -v || exit 1
mkdir -p ../logs
log=../logs/sleep.txt
: > "$log"
./engine.sh recover --sleep --rounds "$rounds" > "$log" 2>&1 & e=$!
tail -f "$log" & t=$!
trap 'kill $t 2>/dev/null' EXIT
until grep -q 'ready, sound is playing' "$log"; do
  kill -0 $e 2>/dev/null || exit 1
  sleep 1
done
n=1
while [ "$n" -le "$rounds" ]; do
  sudo pmset relative wake 25 >/dev/null
  pmset sleepnow >/dev/null
  sleep 5
  caffeinate -u -t 2
  until grep -q "^round $n done" "$log"; do
    kill -0 $e 2>/dev/null || exit 1
    sudo -n -v 2>/dev/null
    sleep 1
  done
  n=$((n + 1))
done
wait $e
sleep 1
