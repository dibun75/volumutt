# Feasibility: go or stop

Question: can a Rust engine built on Core Audio process taps change one app's volume, or move it to another output, reliably
enough to build a product on? This file holds the plan, written before the code, and then every result, good or bad.

**Status: go (2026-12-31). Tests 1 to 5 passed on the Mac mini. Before a release, tests 3 and 4 still have to be run on the MacBook Pro, and the sound tests repeated on the final version. See Verdict at the end.**

## Rival check

| Date | FineTune release | Last code push | Reports we track still open |
|---|---|---|---|
| 2026-12-29 (start) | v1.9.0, 2026-07-09 | 2026-07-09 | 8 of 8 (#491 #477 #429 #461 #465 #424 #185 #101) |
| 2026-12-31 (end) | v1.9.0, 2026-07-09 | 2026-07-09 | 8 of 8, same list |

To repeat: `gh api repos/ronitsingh10/FineTune/releases/latest --jq '.tag_name,.published_at'`

## Design under test

- One tap per routed app. The tap mutes the app's own path to the speakers, so only our copy is heard.
- One private aggregate device per route, made of the chosen output device (which supplies the clock) and the tap (with
  Core Audio's drift compensation on). Its callback applies the volume and writes to the output.
- The callback does no allocation, locking, file access or logging. It shares only atomics and a lock-free ring.
- Gain never goes above 1.0, starts at 0 and is ramped.
- A supervisor thread, outside the audio path, follows device, app and sleep changes, and rebuilds a route when its device
  goes away, its format changes, or its callback stops.
- Taps and private aggregates belong to our process, so macOS should remove them if we die.
- When a routed app stops playing we stop our callback, so we should not keep the Mac awake.

If Core Audio's drift compensation is not good enough, the fallback is our own ring buffer and resampler.

## How we measure

Each test app is a separate process that plays one very quiet sine (-60 dBFS), at 997 Hz or 1499 Hz. Those frequencies share
no factor with 48,000, so a gap or repeat of any length below one second shifts the phase and is visible.

A separate checker process taps the engine's output on each device, so it sees what the engine handed to macOS. For every
sample it tests the sine recurrence `x[n] = 2cos(w)x[n-1] - x[n-2]`:

- **Click, gap or repeat:** the error exceeds 0.5% of the tone's amplitude. (First planned as 2%. Lowered
  before any test run, because one lost sample at the top of the wave gives an error of only 0.85%.) Errors within 10 ms count as one event.
- **Dropout:** the level falls below half for 1 ms or more.
- **Clock drift:** the slope of the tone's phase against the host clock.
- **Delay growth:** the same phase, compared between source and checker.

The checker itself is first tested on made-up signals with known faults, including a single missing sample. It cannot see
faults after macOS takes the samples (the cable, Bluetooth radio or speaker). Those are only covered by listening.

No captured audio is written to disk. Logs hold numbers only.

## Tests and pass marks

| # | Test | Pass |
|---|---|---|
| 0 | Permission: without it, is silence detected and reported? | Clear message, not silence |
| 1 | 8 hours, two test apps, two outputs with separate clocks | 0 dropouts and 0 clicks; delay and memory flat |
| 2 | Bluetooth headset: disconnect and reconnect 20 times | Sound returns by itself 20 of 20 |
| 3 | Sleep and wake 20 times | Sound returns 20 of 20; we hold nothing awake when idle |
| 4 | 30-minute video call, microphone on, call volume changed | No echo, distortion or growing delay |
| 5 | `kill -9` the engine during playback, 20 times | Normal sound returns every time, with no restart |
| 6 | One app to an AirPlay speaker. [Results](airplay.md#tested) | Recorded only; does not decide |

"Flat" in test 1 means: over the last 7 hours delay moves by less than 1 ms and memory grows by less than 1 MB.

**Go** if 1 to 5 pass. **Stop** if one fails for a reason we cannot fix, or if FineTune ships fixes for the reports above.

## Devices

- Test 1: Mac mini speakers plus an output with its own clock. The Samsung monitor doesn't count (see Results). AirPods or
  the Shokz headset are next, if measurement shows a separate clock and the battery lasts. Otherwise a USB audio device.
  A 15-minute rehearsal comes before the 8 hours.
- Test 2: AirPods.
- Test 3: on the Mac mini, and on the MacBook Pro including closing the lid.
- Test 4: AirPods as the microphone with a phone at the other end, and once with the MacBook's own microphone, because
  AirPods change audio mode during calls.
- Test 6: LG OLED TV, if it supports AirPlay.

## Safety in tests

The Mac mini has a Bluetooth keyboard and mouse, so no test turns off, resets or unpairs anything. In test 2 a person puts
the AirPods in their case and takes them out; the script only watches. The 20 sleep rounds refuse to start until one trial
has shown that the keyboard wakes the Mac.

## How to run

Build with `scripts/build.sh`, then:

| Test | Command | Needs a person? |
|---|---|---|
| 0 | `scripts/engine.sh check` | Once, to allow audio recording |
| 1 | `scripts/test-soak.sh UID-A UID-B` (UIDs from `scripts/engine.sh devices`) | No |
| 2 | `scripts/test-bluetooth.sh` | Yes, to disconnect and reconnect |
| 3 | `scripts/test-sleep.sh try` first, then `scripts/test-sleep.sh` | Yes: wake it once by keyboard, then the password |
| 4 | `scripts/test-call.sh chrome` or `zoom`, once in a call | Yes |
| 5 | `scripts/test-kill.sh` | Yes, to listen |

## Results

Mac mini M4 Pro, macOS 27.3, 48 kHz.

### 2026-12-29, short trials

- **Test 0, permission: passed.** Started from a shell without the permission, macOS gave silence and no error, as expected.
  The first version still muted the app and played that silence. The engine now captures its own quiet tone first, and
  refuses to touch any app if it hears nothing.
- **Test 1, one-minute trials: clean, but not the real test.** Two apps, speakers and monitor: 0 clicks, 0 dropouts,
  0 skipped cycles, 0 overloads. Engine CPU 4 to 5% of one core (including the checks), memory 6 MB.
- **The speakers and the monitor share one clock.** Over 55 s they ran 3.05 and 3.07 ppm from the Mac's own clock, so this
  pair can't show drift. An 8-hour run on it was started and stopped within a minute for that reason.
- **Test 3, part: no hold on sleep.** With a routed app playing or idle, `pmset -g assertions` listed none for the engine.
  Full sleep and wake rounds are still to do.
- **Test 5, part: the audio service drops our tap's connections about 10 ms after `kill -9`** (one kill, from the system
  log). A listener still has to confirm it: a tap hears an app before it is muted, so software can't tell whether the
  sound is back on the speaker.
- **Taps must be private.** In a trial with non-private taps, macOS kept all three after the engine was killed, with their
  muting. The engine only makes private ones.
- **One allocation on the audio thread,** in a trial, came from a lock in the test checker, not the engine. The lock is
  gone, and the next trial counted 0.
- **Keyboard wake trial: no result.** The Mac slept for about one second, then a packet from another device on the local
  network woke it (`pmset -g log`: `E_RX_IP_PACKET`). No key press was involved. The script now offers to switch off "Wake for network access"
  during the test and restores it afterwards.
- **Second keyboard wake trial: Bluetooth woke the Mac** 22 s after the screen went dark, which fits the instruction to count
  to 20 and press a key. The log can't tell the keyboard from the mouse, so Arunav was asked: it was the
  mouse, so the keyboard was still unproven. The script wrongly
  called it "no result": it wanted 10 s of sleep, but this Mac takes 13 s from dark screen to sleep. The limit is now 5 s.
- **Third keyboard wake trial: passed.** The Mac slept 33 s, Bluetooth woke it, and Arunav confirmed it was a key press.
  The 20 rounds are unlocked.

### 2026-12-30

- **Test 5, kill during playback: passed, 20 of 20.** Arunav heard the hum stop and come back by itself every time on the
  Mac mini speakers, with no restart (`scripts/test-kill.sh`).
- **Test 3, sleep and wake on the Mac mini: 19 of 20 rounds counted and passed.** Sound came back by itself after all 20
  wake-ups, within 1.4 s on the speakers and 2.8 s on the monitor (from the first moment awake to clean sound). Round 1 did not count: something woke
  the Mac after 3 s, and a round needs at least 5 s of sleep. One more counted round is needed for a pass.
- **Found in that run:** while the Mac fell asleep, the engine rebuilt its audio about once a second. No harm seen, but
  wasteful. Restarts now slow down from 0.5 s to 8 s, and start afresh on wake. The run above used the old version, so a
  short repeat has to confirm the new one.
- **The monitor's output came and went twice in a one-minute check of the new version,** the second time at the moment the
  log says the screen turned on (12:01:18). The engine moved that app to the speakers and back by itself each time. The
  checker listening on the speakers counted 562 clicks, which is expected when a second tone joins the one it checks; the
  engine's own check of each app counted 0. Repeated with the screen kept on: 0 clicks, 0 dropouts, 0 device changes.
  Long runs must keep the screen on.
- **Speakers and Shokz headset have separate clocks.** Over 55 s the speakers ran at 48,000.135 Hz (+2.8 ppm against the
  Mac's clock) and drifted slightly, while the Shokz (OpenRun Pro, 44,100 Hz, A2DP) ran at exactly 44,100.021 Hz
  (+0.5 ppm). The gap of about 2.3 ppm adds up to roughly 67 ms over 8 hours, so an engine that ignores it would fail.
  The pair counts for test 1. It is a small gap, so a USB device with a larger one is still worth testing before a release.

- **One-minute trial, speakers and Shokz: clean.** 0 clicks, 0 dropouts and 0 skipped cycles on both, with the second app
  crossing from the speakers' clock at 48 kHz to the headset's at 44.1 kHz.
- **15-minute rehearsal, speakers and Shokz: sound clean, memory not.** Both outputs: 0 clicks, 0 dropouts, 0 skipped
  cycles, 0 overloads. Delay moved by 0.001 ms on the speakers and 0.011 ms on the Shokz. CPU 3%.
  Memory grew steadily, from 5,809 to 6,081 KB in 13 minutes. Over 7 hours that is about 9 MB, which would fail the
  1 MB limit. Cause: a small temporary object leaked each time the engine asked macOS for a name, four times a second.
  Fixed, with a test (`cargo test polling`): the old code grew by 164 KB in 2,000 rounds, the new one by 0.
- **10-minute repeat with the fix: clean and flat.** Memory stayed between 5,761 and 5,841 KB, with no steady rise. 0 clicks, dropouts, skipped cycles or overloads on both outputs. Delay moved by less than 0.01 ms.
- **Test 2, AirPods, first try: 20 of 20 in the script, but it doesn't count as a disconnect test.** Each round, the
  AirPods disappeared as an output when they left the ears, the sound moved to the speakers, and it came back when they
  returned (0.2 s and 0.3 s in the last round). But the system's Bluetooth log shows one connection for the whole run and
  no disconnect until 16 s after the last round. The script asked for the AirPods back too soon. So this shows 20 clean
  output switches. The script now waits until macOS lists the headset as not connected, and counts only those rounds.
- **Test 2, second try: 3 rounds failed because of the test player, then stopped.** This time the link really dropped. The
  player that makes the hum had opened the AirPods directly and stopped for good when they went away, so the engine had
  nothing to carry. The player now follows the default output, as ordinary apps do. Checked by moving the default output
  to the monitor and back: sound continued by itself both times, with gaps of 51 and 35 ms while the player moved.
- Arunav set this test to 10 rounds instead of 20.
- **Test 2, AirPods, third try: passed, 10 of 10,** counting only rounds where macOS listed the AirPods as not connected.
  In the last round the sound moved to the speakers after 0.2 s and was back in the AirPods 0.5 s after they reappeared.
  The system's Bluetooth log shows a disconnect for each of the 10 rounds.
- **Test 3, three more rounds on the improved engine: 2 counted and passed.** Round 1 did not count: a network packet woke
  the Mac after 2 s, just after "Wake for network access" was switched off. Sound came back there too. Restarts while
  falling asleep now slow down as intended.
- **Test 3 on the Mac mini: passed.** In all, 23 wake-ups and no failure: sound returned by itself every time, within 1.4 s
  on the speakers and 2.8 s on the monitor. 21 of them followed a real sleep and count (19 on the first version, 2 on the
  improved one). The other 2 slept under 5 s. The MacBook Pro, with the lid closed, is still to do.
- **Test 4, Google Meet in Chrome, AirPods as microphone and output, 30 minutes: clean, one comparison open.**
  0 skipped cycles, 0 overloads, no rebuild, and no silent second after the first minute. The engine's delay stayed at
  40.00 ms by Core Audio's own timestamps. The AirPods ran in call mode (24 kHz, mono). Volume changed between 100% and 50%
  every minute. Arunav heard gaps in music picked up by the phone, but not in speech. Meet's noise suppression is the
  likely cause, but the songs have only been heard with the engine running, so a comparison without it is still needed.
  Speech was still clear at the end.
- **Test 4, echo check: no echo.** A separate short Meet call, both sides unmuted, AirPods on the desk by the Mac as its
  microphone and output. Arunav spoke into the phone from another room and did not hear their own voice come back.

**2026-12-30, finished app, AirPods in and out of the case while a video plays in Firefox:** once, the sound vanished after the
AirPods came back. They refused the music stream, macOS fell back to call mode, and the stream never restarted. Firefox had
opened them first, so the stall probably starts outside Volumutt, but we kept the AirPods open while Firefox stopped for 0.7 s,
which probably blocked the recovery. We now release Bluetooth outputs as soon as the app pauses. After that, 3 of 3 reconnects
worked and the stream started each time. The stall did not happen again, so the fix is not proven on a real one. macOS pauses
the video when AirPods leave the ears.

**2026-12-31, test 1, 8 hours, speakers and Shokz: passed.** Engine from commit 8287823, two test apps, 480 rows from 22:59 to
06:59, none missing. Arunav used the Mac normally for part of it.

| | Speakers (48 kHz) | Shokz, Bluetooth (44.1 kHz) | Limit |
|---|---|---|---|
| Clicks, dropouts, skipped cycles, overloads | 0 | 0 | 0 |
| Delay range over the last 7 hours | 0.004 ms | 0.036 ms | 1 ms |

Memory stayed between 5,825 and 5,953 KB over the last 7 hours and ended where it began (5,905 KB). CPU was about 3% of one core.
No memory allocation on the audio thread and no rebuild after the start. The two clocks ran 3 to 6 ppm apart, which adds up to
more than 0.1 s over the night, so the drift correction was really used. The numbers cover sound up to the point where macOS
takes it, not the Bluetooth radio, and nobody listened to the Shokz overnight.
To repeat: `scripts/test-soak.sh BuiltInSpeakerDevice <Bluetooth output UID> 480`

Test 6: not run yet. It does not decide.

## Verdict: go

Tests 1 to 5 passed on the Mac mini, and FineTune has shipped nothing since the start: still v1.9.0, with all 8 reports open.

Still open, and needed before a release:
- Tests 3 (with the lid closed) and 4 on the MacBook Pro.
- Tests 1, 2, 3 and 5 again on the final version. The engine has changed a lot since the one tested here.
- In test 4, whether music in a Meet call also has gaps without Volumutt.
- The AirPods stall of 2026-12-30: the fix is in, but has not met a real stall.

## Repeats on the release version

Audio path from commit 4604e0d, on the Mac mini.

- **2026-12-31, test 5, kill:** ran 20 rounds. Arunav reported that it works fine.
- **2026-12-31, test 2, AirPods:** ran 10 rounds. Arunav reported that it works fine. The system's Bluetooth log shows the
  disconnects.
- **2026-12-31, test 3, sleep and wake (`scripts/test-sleep.sh`):** sound came back by itself after all 20 wake-ups, within
  1.4 s on the speakers and 2.9 s on the monitor. The script says 18 of 20, because rounds 1 and 3 did not count: a network
  packet woke the Mac after 2 to 3 s, and a round needs at least 5 s of sleep. Run with the test engine, which has the same
  sound code as 0.1.0 and 0.1.1.
- **2027-01-01, test 1, 8 hours, speakers and Shokz: passed, with one thing to look into.** 480 rows from 11:39 to 19:39, none
  missing. 0 clicks, dropouts, skipped cycles and overloads on both outputs, and no rebuild after the start. Over the last 7
  hours delay moved by 0.012 ms on the speakers and 0.13 ms on the Shokz (limit 1 ms).
  Memory rose slowly: the hourly average went from 5,890 to 6,097 KB over the last 7 hours, about 0.2 MB (limit 1 MB). The
  overnight run on the earlier version stayed flat. Same test engine as in test 3.
  Likely cause, and not a leak: macOS keeps notes inside our process about apps that come and go, and the Mac was in use that
  day. In a separate trial that started 560 short-lived apps, memory rose by 0.3 MB during the first 40 and then stopped.
- Tests 3 and 4 on the MacBook Pro: not run yet.
