<p align="center"><a href="https://dibun75.github.io/volumutt/"><img src="docs/images/logo.svg" width="160" alt="Volumutt logo: a dog whose ears are volume sliders"></a></p>
<h1 align="center">Volumutt</h1>
<p align="center">Every app on its own leash.</p>
<p align="center">
<a href="https://github.com/dibun75/volumutt/releases/latest"><b>Download</b></a> &nbsp;
<a href="https://dibun75.github.io/volumutt/">Website</a> &nbsp;
<a href="CHANGELOG.md">Changelog</a> &nbsp;
<a href="https://github.com/dibun75/volumutt/issues">Report a problem</a>
</p>
<p align="center"><a href="https://dibun75.github.io/volumutt/#demo"><img src="docs/images/demo.gif" width="720" alt="A 20-second demo: Safari is turned down while Music stays the same, then Music moves to the monitor, is muted and comes back"></a></p>

Your Mac has one volume for everything. Volumutt gives each app its own: turn down the browser, mute a noisy app, or send
music to the speakers and a call to your headset.

![The Volumutt window: Firefox on the default output, Google Chrome on a monitor and Music on an AirPlay speaker, each with its own slider](docs/images/window.png)

> **What has been tested:** On one Mac mini, two apps played on two outputs for 8 hours without a dropout, and sound came back by
> itself after each of 20 wake-ups from sleep, 18 of them long enough to count. Not tested yet: any MacBook, and the features
> listed under "not yet tried by hand". Every result, including the bad ones, is in
> [docs/feasibility.md](docs/feasibility.md).

## Install
You need an Apple silicon Mac with macOS 14.2 or later.
[Download the latest version](https://github.com/dibun75/volumutt/releases/latest), open it and drag Volumutt to
Applications. Or use Homebrew:

```
brew tap dibun75/volumutt https://github.com/dibun75/volumutt
brew install --cask dibun75/volumutt/volumutt
```

Play something, click the dog in the menu bar and move a slider. macOS asks for permission to record audio, because that is
how Volumutt gets hold of an app's sound. Until you allow it, your apps play as usual.

## What it does
Tried by hand on one Mac mini:

| | |
|---|---|
| **Volume for each app** | A slider, mute button and level meter for each app, in the menu bar or a window |
| **Output for each app** | Music on the speakers, a call on your headset. If one disconnects, the app moves to another output and goes back when it returns |
| **Clean start** | An app you turned down opens at that volume. Needs macOS 26 or later, and Safari can still be loud for a moment |
| **Quieter during calls** | Other apps drop to a lower volume during a call, if you turn it on. Other tabs of the browser that has the call stay as they are |
| **Microphone switch** | Mutes all microphones at once |
| **Monitor volume** | A volume slider for monitors that have none. Using the volume keys for it needs the Input Monitoring permission |

It remembers your choices after a restart, and leaves apps alone until you change something.

Also tried by hand:

- **Sound of each app:** balance, a 10-band equaliser, evening out loud parts, and up to 200% with a limiter
- **Less background noise in calls:** keeps voices and takes away sounds such as fans and typing, with the voice isolation that
  comes with macOS. Tried with a video, not yet in a real call. Music almost disappears, so switch it on only for calls
- **Recording** an app to a WAV file, only when you press Record. It records the sound before volume and equaliser, and leaves
  out pauses
- **Several outputs for one app.** They may echo, because each output has its own delay
- **AirPlay for one app,** tried with a MacBook as the speaker. It is heard about a second later, and a macOS update could
  break it, because Apple has no official way to do this. [How it works](docs/airplay.md)
- **A volume limit,** for outputs that have their own volume
- **Scenes** that save and restore your setup
- **Keyboard shortcuts,** actions for the Shortcuts app and `volumutt:` links
- **Pausing Music and Spotify** during calls. macOS asks for permission for each

[The guide](docs/guide.md) explains every option and where to find it.

## New, not yet tried by hand
These pass automated tests where a test is possible, but nobody has checked them by ear or by clicking through them yet.

- Headphone correction from a file you choose
- An order of preferred outputs, and renaming or hiding them
- Pinning and ignoring apps

## What it can't do
- Use two AirPlay speakers for two different apps, or match a video to an AirPlay speaker
- Feed app sound into Zoom or OBS as a microphone
- Give each browser tab its own volume
- Run on Intel Macs

## Privacy
Sound stays on your Mac, with one exception: if you choose an AirPlay speaker for an app, macOS sends that app's sound over
your network to that speaker. Volumutt makes no other use of the network, has no accounts or analytics, and records only when
you press Record.

## If something sounds wrong
Quit Volumutt, and normal Mac sound comes back. To see what might be in the way, open Check-up in the window or run:

```
/Applications/Volumutt.app/Contents/MacOS/Volumutt doctor
```

## Remove it
1. In Settings, turn off "Open at login" if you turned it on. Quit Volumutt and move the app to the Trash.
2. To remove its settings and permissions too, run:

```
rm -r ~/Library/Application\ Support/Volumutt
defaults delete dev.volumutt.app
tccutil reset All dev.volumutt.app
```

With Homebrew, `brew uninstall --zap volumutt` removes the app and its settings.

It installs nothing else: no driver, no background service.

## Build it yourself
You need Xcode and [Rust](https://rustup.rs).

```
scripts/build-app.sh
open build/Volumutt.app
```

## How it works
A Rust engine captures each app you change with a Core Audio process tap, applies the volume and plays the result on the
output you chose. The SwiftUI app talks to it through a small C interface. If Volumutt quits or crashes, macOS removes the
tap and the app plays by itself again.

## Licence
[Apache-2.0](LICENSE). The packages it includes are in [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).
