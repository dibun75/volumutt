#!/bin/sh
# Test 3. Save your work first. Asks for your password: only an administrator may schedule a wake-up.
#   scripts/test-sleep.sh try    one sleep, which YOU end with the keyboard. Do this first.
#   scripts/test-sleep.sh        20 sleeps that wake by themselves (about 20 minutes)
cd "$(dirname "$0")" || exit 1
mkdir -p ../logs
proof=../logs/keyboard-wakes
if [ "$1" = try ]; then
  rm -f "$proof"
  echo "The Mac will sleep in a moment. Wait 15 seconds, then press a key to wake it."
  echo "If the keyboard doesn't work, wait: the Mac wakes itself after 2 minutes."
  sudo pmset relative wake 125 || exit 1
  sleep 5
  a=$(date +%s)
  pmset sleepnow >/dev/null
  # A gap in the clock shows when we were asleep.
  last=$(date +%s)
  while :; do
    sleep 1
    now=$(date +%s)
    [ $((now - last)) -ge 5 ] && break
    [ $((now - a)) -ge 180 ] && { echo "RESULT: the Mac never slept"; exit 1; }
    last=$now
  done
  echo "Slept about $((now - last)) seconds."
  if [ $((now - last)) -ge 100 ]; then
    echo "RESULT: FAILED, the timer woke the Mac, not the keyboard. Don't run the 20 rounds."
    exit 1
  fi
  printf 'Did a key press on your keyboard wake it, and do the keyboard and mouse work now? [y/n] '
  read -r ok
  [ "$ok" = y ] || { echo "RESULT: FAILED. Don't run the 20 rounds."; exit 1; }
  date > "$proof"
  echo "RESULT: the keyboard wakes this Mac"
  exit 0
fi
[ -f "$proof" ] || { echo "First run: $PWD/test-sleep.sh try"; exit 1; }
rounds=${1:-20}
sudo -v || exit 1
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
  # Never sleep without a wake-up set.
  sudo -n pmset relative wake 25 >/dev/null || { echo "Could not schedule a wake-up, stopping."; exit 1; }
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
