# Changelog

## Not released yet
- When an AirPlay speaker is gone, the app now says how to choose it again.

## 0.3.0, 2027-01-01
- **Reduce background noise** for one app: for calls, it keeps voices and takes away sounds such as fans and typing. It uses the
  voice isolation that comes with macOS, runs on your Mac and is off until you switch it on.

## 0.2.0, 2027-01-01
- AirPlay for one app: choose "AirPlay speaker…" in the app's output menu. Nothing goes over your network until you pick a
  speaker there. Sound is heard about a second later, and you choose the speaker again after you quit Volumutt.
- If the AirPlay speaker disappears, the app plays on the Mac again within about 10 seconds.

## 0.1.2 beta, 2027-01-01
- Wherever Volumutt needs you to change something in System Settings, a button now opens the right page: for the volume keys,
  pausing Music and Spotify, opening at login, and in Check-up.
- Settings now shows every option for each app and each output. Before, they were only in the "…" menus.
- The output and "…" menus no longer flicker while sound plays.
- A [guide](docs/guide.md) to every option, with a link in Settings.

## 0.1.1 beta, 2026-12-31
- A `volumutt://` link no longer closes and reopens the Volumutt window.
- Muting an app no longer moves the rows below it.

The tests that 0.1.0 still needed are still to be done.

## 0.1.0 beta, 2026-12-31
First version, for Apple silicon Macs with macOS 14.2 or later.

- Volume, mute and output for each app, from the menu bar or a window
- Apps move to another output when theirs disconnects, and go back when it returns
- Several outputs at once for one app
- Lower other apps, or pause Music and Spotify, during calls
- One switch that mutes every microphone
- Balance, ten-band equaliser, loudness evening, and up to 200% with a limiter
- A volume for monitors that have none, volume limits, and headphone corrections from a file
- Scenes, keyboard shortcuts, Shortcuts actions and `volumutt://` links
- Recording one app to a WAV file
- Check-up, which looks for missing permissions and other audio apps in the way

Not tested on this version yet: 8 hours of playing, sleep and wake, any MacBook, and most of the newer features. The
[README](README.md) lists which.
