<p align="center"><img src="docs/images/logo.svg" width="160" alt="Volumutt logo: a dog whose ears are volume sliders"></p>
<h1 align="center">Volumutt</h1>
<p align="center">Every app on its own leash.</p>

Your Mac has one volume for everything. Volumutt gives each app its own: turn down the browser, mute a noisy app, or send
music to the speakers and a call to your headset.

![The Volumutt window with a volume slider and an output menu for each app](docs/images/window.png)

> **In development.** There is no download yet. The first sound tests passed on one Mac mini, including 8 hours without a
> dropout. Tests on a MacBook are still to come. Every result, including the bad ones, is in
> [docs/feasibility.md](docs/feasibility.md).

## What it does
Tried by hand on one Mac mini:
- One row for each app, with its own volume, mute and level meter, in the menu bar or a window
- An output for each app. If it disconnects, the app moves to another output and goes back when it returns
- Clean start: an app you turned down opens at that volume. This needs macOS 26 or later, and Safari can still be loud for a
  moment
- Lowers other apps during a call, if you turn it on. A call is any app that uses the microphone and plays sound. Other tabs
  of the browser that has the call are not lowered
- Mutes all microphones at once

It remembers your choices after a restart, and leaves apps alone until you change something.

## New, not yet tried by hand
These pass automated tests where a test is possible, but nobody has checked them by ear or by clicking through them yet.
- An order of preferred outputs, and your own names for outputs or hiding them
- Several outputs for one app. They may echo, because each output has its own delay
- A volume limit for an output. Only for outputs that have their own volume
- A volume slider for monitors that have none. Using the volume keys for it needs the Input Monitoring permission
- Balance, volume up to 200% with a limiter, and evening out loud and quiet parts, for each app
- A 10-band equaliser for each app and output, and headphone correction from a file you choose
- Scenes that save and restore your setup
- Pinning and ignoring apps
- Pausing music during calls. Only for Music and Spotify, and macOS asks for permission for each
- Recording an app to a WAV file, only when you press Record. It records the sound before volume and equaliser, and leaves out
  pauses
- Keyboard shortcuts, actions for the Shortcuts app and `volumutt:` links

## What it can't do
- Send one app to AirPlay. [docs/airplay.md](docs/airplay.md) explains why
- Feed app sound into Zoom or OBS as a microphone. This is planned

## Build it
You need an Apple silicon Mac with macOS 14.2 or later, Xcode and [Rust](https://rustup.rs).

```
scripts/build-app.sh
open build/Volumutt.app
```

Play something, click the dog in the menu bar and move a slider. macOS asks for permission to record audio, because that is
how Volumutt gets hold of an app's sound. Until you allow it, your apps play as usual.

## Privacy
Sound never leaves your Mac. Volumutt makes no network connections, has no accounts or analytics, and
records only when you press Record.

## If something sounds wrong
Quit Volumutt, and normal Mac sound comes back. To see what might be in the way, open Check-up in the window or run:

```
build/Volumutt.app/Contents/MacOS/Volumutt doctor
```

## Remove it
1. In Settings, turn off "Open at login" if you turned it on. Quit Volumutt and move the app to the Trash.
2. To remove its settings and permissions too, run:

```
rm -r ~/Library/Application\ Support/Volumutt
defaults delete dev.volumutt.app
tccutil reset All dev.volumutt.app
```

It installs nothing else: no driver, no background service.

## How it works
A Rust engine captures each app you change with a Core Audio process tap, applies the volume and plays the result on the
output you chose. The SwiftUI app talks to it through a small C interface. If Volumutt quits or crashes, macOS removes the
tap and the app plays by itself again.

## Licence
[Apache-2.0](LICENSE)
