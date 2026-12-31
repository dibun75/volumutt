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
- Volume and mute for each app, from the menu bar or a window
- An output for each app. If it disconnects, the app moves to the default output and goes back when it returns
- Level meters that show what is making noise
- Remembers your choices after a restart
- Leaves apps alone until you change something

## What it can't do
- Make an app louder than it plays by itself
- Equaliser, AirPlay and recording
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
Sound never leaves your Mac. Volumutt makes no network connections, has no accounts or analytics, and records nothing.

## If something sounds wrong
Quit Volumutt, and normal Mac sound comes back. To see what might be in the way, open Check-up in the window or run:

```
build/Volumutt.app/Contents/MacOS/Volumutt doctor
```

## Remove it
Quit Volumutt, delete the app, and delete `~/Library/Application Support/Volumutt`. It installs nothing else.

## How it works
A Rust engine captures each app you change with a Core Audio process tap, applies the volume and plays the result on the
output you chose. The SwiftUI app talks to it through a small C interface. If Volumutt quits or crashes, macOS removes the
tap and the app plays by itself again.

## Licence
[Apache-2.0](LICENSE)
