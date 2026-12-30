#!/bin/sh
# Test 3. Save your work first. Asks for your password: only an administrator may schedule a wake-up.
#   scripts/test-sleep.sh try    one sleep, which YOU end with the keyboard. Do this first.
#   scripts/test-sleep.sh lid    10 sleeps on a MacBook, by closing and opening the lid yourself. No password needed.
#   scripts/test-sleep.sh        20 sleeps that wake by themselves (about 20 minutes)
cd "$(dirname "$0")" || exit 1
mkdir -p ../logs
if [ "$1" = lid ]; then
  echo "Unplug any external screen. When it says 'waiting for sleep': close the lid, count to 20, open it and unlock."
  echo "Then wait for the next 'waiting for sleep'. You should hear the quiet hum again each time."
  exec ./engine.sh recover --sleep --rounds "${2:-10}"
fi
proof=../logs/keyboard-wakes
if [ "$1" != try ] && [ ! -f "$proof" ]; then
  echo "First run: $PWD/test-sleep.sh try"
  exit 1
fi

tail_pid=
womp=$(pmset -g | awk '$1 == "womp" { print $2 }')
restore() {
  [ -n "$tail_pid" ] && kill "$tail_pid" 2>/dev/null && pkill -f 'volumutt-engine recover --sleep'
  if [ "$womp" = 1 ]; then
    if sudo pmset -a womp 1; then echo "Wake for network access is back on."
    else echo "Could not restore it. Run: sudo pmset -a womp 1"; fi
  fi
}
if [ "$womp" = 1 ]; then
  echo "Other devices on your network can wake this Mac early and spoil the test."
  printf 'Turn off "Wake for network access" during the test, and back on at the end? [y/n] '
  read -r ok
  [ "$ok" = y ] || { echo "Nothing changed. Stopping."; exit 1; }
  sudo -v || exit 1
  trap restore EXIT
  trap 'exit 1' INT TERM HUP
  sudo pmset -a womp 0 || exit 1
  echo "Giving the change 15 seconds to take effect." # without this, the first sleep was cut short twice
  sleep 15
fi

# When the Mac last went to sleep or woke, in seconds.
stamp() { sysctl -n "kern.$1" | sed 's/.*{ sec = \([0-9]*\).*/\1/'; }

if [ "$1" = try ]; then
  rm -f "$proof"
  echo "The Mac will sleep in 5 seconds. Count to 30 after the screen goes dark, then press a key."
  echo "Don't touch anything before that. If the keyboard doesn't work, wait: the Mac wakes itself after 2 minutes."
  sudo pmset relative wake 125 || exit 1
  sleep 5
  old=$(stamp waketime)
  pmset sleepnow >/dev/null
  n=0
  while [ "$(stamp waketime)" = "$old" ]; do
    n=$((n + 1))
    [ $n -ge 150 ] && { echo "RESULT: the Mac never slept"; exit 1; }
    sleep 1
  done
  sleep 3
  slept=$(($(stamp waketime) - $(stamp sleeptime)))
  why=$(pmset -g log | grep -E ' Wake  +' | tail -1 | sed 's/.*due to //; s/ Using .*//')
  echo "Slept $slept seconds. Woken by: $why"
  case $why in *E_RX_IP_PACKET*) echo "RESULT: no result, the network woke the Mac. Try again."; exit 1 ;; esac
  if [ "$slept" -lt 5 ]; then
    echo "RESULT: no result, something woke the Mac early. Try again."
    exit 1
  fi
  if [ "$slept" -ge 100 ]; then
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

rounds=${1:-20}
sudo -v || exit 1
log=../logs/sleep.txt
: > "$log"
./engine.sh recover --sleep --rounds "$rounds" > "$log" 2>&1 & e=$!
tail -f "$log" & tail_pid=$!
trap restore EXIT
until grep -q 'ready, sound is playing' "$log"; do
  kill -0 $e 2>/dev/null || exit 1
  sleep 1
done
n=1
while [ "$n" -le "$rounds" ]; do
  # Never sleep without a wake-up set. Falling asleep takes about 13 s here, so 45 s leaves a real sleep.
  sudo -n pmset relative wake 45 >/dev/null || { echo "Could not schedule a wake-up, stopping."; exit 1; }
  old=$(stamp waketime)
  pmset sleepnow >/dev/null
  t=0
  while [ "$(stamp waketime)" = "$old" ]; do
    t=$((t + 1))
    [ $t -ge 120 ] && { echo "The Mac did not sleep in round $n, stopping."; exit 1; }
    sleep 1
  done
  caffeinate -u -t 2 # screen on, so the monitor's sound comes back
  until grep -q "^round $n done" "$log"; do
    kill -0 $e 2>/dev/null || exit 1
    sudo -n -v 2>/dev/null
    sleep 1
  done
  n=$((n + 1))
done
wait $e
sleep 1
