# Feasibility: go or stop

Question: can a Rust engine built on Core Audio process taps change one app's volume, or move it to another output, reliably
enough to build a product on? This file holds the plan, written before the code, and then every result, good or bad.

**Status: tests not run yet.**

## Rival check

| Date | FineTune release | Last code push | Reports we track still open |
|---|---|---|---|
| 2026-12-29 (start) | v1.9.0, 2026-07-09 | 2026-07-09 | 8 of 8 (#491 #477 #429 #461 #465 #424 #185 #101) |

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

- **Click, gap or repeat:** the error exceeds 2% of the tone's amplitude. Errors within 10 ms count as one event.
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
| 6 | One app to an AirPlay speaker | Recorded only; does not decide |

"Flat" in test 1 means: over the last 7 hours delay moves by less than 1 ms and memory grows by less than 1 MB.

**Go** if 1 to 5 pass. **Stop** if one fails for a reason we cannot fix, or if FineTune ships fixes for the reports above.

## Devices

- Test 1: Mac mini speakers and the monitor's audio output, if measurement shows their clocks differ. Otherwise a USB or
  Bluetooth device.
- Test 2: AirPods or another Bluetooth headset.
- Test 4: a microphone (the Mac mini has none) and someone or something at the other end of the call.
- Test 6: any AirPlay speaker or TV.

## Results

None yet.
