# Volumutt guide

Click the dog in the menu bar for the quick controls. Press Open Volumutt there for everything else. This guide describes
version 0.2.0. Older versions don't have everything here.

## Each app
An app appears when it makes a sound. In its row you set the volume, mute it and choose where it plays.

The other options are in two places: **Settings, Options for each app**, and the **"…"** at the right of the app's row.

| Option | What it does |
|---|---|
| Reduce background noise | For calls (from version 0.3, not out yet). Keeps voices and takes away sounds such as fans and typing. Other people talking in the background stay, and music almost disappears. You hear everything about 0.06 seconds later, as one sound in the middle. It changes what you hear, not what others hear from your microphone |
| Even out loudness | Turns loud parts down, for films and podcasts. It never makes anything louder |
| Allow up to 200% | Lets the slider go past 100% for apps that are too quiet. A limiter holds back the loudest peaks. Start low |
| Balance | Moves the sound to the left or right |
| Equaliser | Ten bands, with ready-made settings such as Clear voices. Lifting a band turns the rest down, so the app doesn't get louder |
| Record | Saves the app's sound to a WAV file until you press Stop. It records before volume and equaliser, and leaves out pauses |
| Pin to the top | Keeps the app at the top of the list, even while it is closed |
| Ignore this app | The app plays as if Volumutt weren't there. To undo it, open Apps and press Stop ignoring |
| Back to normal | Full volume, default output and no other changes |

### Where an app plays
Click the output's name in the app's row.
- **Default output** follows the Mac.
- Any other choice stays with the app. If that output disconnects, the app moves to another one and goes back when it returns.
- **Play here as well** adds a second output. Two speakers in one room may echo, because each has its own delay.
- **AirPlay speaker…** opens a small window where you choose a speaker. Only this app plays there, about a second later, so
  videos won't match. Volume and mute are heard a second later too. Other apps can then use the same speaker, but not a second
  one. If the speaker goes away, the app plays on the Mac again within about 10 seconds. After you quit Volumutt, choose the
  speaker again.

## Each output
Look under **Settings, Options for each output**, or under **Outputs** and the **"…"** next to an output.

| Option | What it does |
|---|---|
| Rename | Changes the name in Volumutt only |
| Add a volume slider | For outputs without their own volume, such as many monitors. You can also use the volume keys for it. That needs the Input Monitoring permission, and it only listens for those keys |
| Limit the volume | For outputs with their own volume. It never goes above your limit |
| Equaliser | Changes every app that plays there |
| Import headphone correction | Reads a parametric equaliser file from your Mac, such as `ParametricEQ.txt` from AutoEq |
| Hide from menus | Takes the output out of the menus in Volumutt only |

Under **Outputs** you can also choose which outputs to try first when an app's own output is not connected.

## Calls
In **Settings**:
- **Lower other apps during calls** turns the others down while an app uses the microphone and plays sound. They come back after
  the call.
- **Pause Music and Spotify during calls** pauses them and plays on afterwards. macOS asks once for each.

**Mute microphones** in the menu bar panel mutes every microphone that can be muted.

## Scenes
A scene remembers the volume, mute and output of every app. Set things up, open **Scenes**, type a name and save. Using a scene
puts all other apps back to normal.

## Shortcuts and links
- **Keyboard:** turn on **Keyboard shortcuts in every app** in Settings, and click a shortcut to change it. To start with, they
  are ⌃⌥↑ and ⌃⌥↓ for the front app's volume, ⌃⌥M to mute it, ⌃⌥N for the microphones and ⌃⌥V for the panel.
- **Scrolling** over a volume slider moves it in small steps.
- **Shortcuts app:** look for Set App Volume, Mute App, Use Scene and Mute Microphones.
- **Links:** these work from scripts and other apps.

```
open "volumutt://volume?app=Music&to=40"
open "volumutt://mute?app=Music&on=yes"
open "volumutt://scene?name=Work"
open "volumutt://mute-microphones"
open "volumutt://open"
```

## Permissions
When Volumutt needs one, it shows a button that opens the right page of System Settings.

| Permission | What it is for |
|---|---|
| Screen & System Audio Recording | Changing an app's volume or output. Volumutt doesn't look at your screen |
| Input Monitoring | The volume keys, only if you turn them on |
| Automation | Pausing Music and Spotify, only if you turn it on |

## If something is wrong
Open **Check-up** in the window. To start over, press **Reset all apps** in Settings. If you quit Volumutt, your Mac sounds the
way it did before. [Report a problem](https://github.com/dibun75/volumutt/issues) if it stays.
