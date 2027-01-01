# How AirPlay for one app works

macOS has no public way for an app like Volumutt to send one other app to an AirPlay speaker. Core Audio shows an AirPlay
output only while the whole Mac plays there.

So Volumutt starts a small program of its own, `app/airplay/main.m`, when you choose "AirPlay speaker…". It plays the app's sound
with Apple's `AVSampleBufferAudioRenderer` and shows Apple's AirPlay button. Joining the two needs four calls that Apple doesn't
document:

| Call | For |
|---|---|
| `outputContext` of the renderer | Where the renderer plays |
| `ID` and `outputDevices` of that context | Its name, and the speaker chosen for it |
| `setOutputContextID:` of the button | Makes the button change that, and not the Mac's output |

- **If a macOS update changes them,** the program notices that a call is missing and says so. If it crashes, Volumutt goes on
  and the app plays on the Mac.
- **No speaker, no sound from it.** Without a chosen speaker it takes no sound, or the app would be heard twice.
- **Delay:** one second of sound waits at the speaker. The clocks of the Mac and the speaker differ a little, so Volumutt plays
  up to 0.05% faster or slower to keep it at about a second.
- **A speaker that drops off the network:** macOS waits two minutes before it gives up. Volumutt looks once a second whether the
  speaker still answers, in this Mac's own list of connections (`netstat`). After 6 seconds without an answer, the app plays on
  the Mac. If the speaker answers again within the two minutes, the app goes back to it.
- **The network:** macOS connects to the speaker and sends the sound. Nothing goes anywhere before you choose one.

## Tested
On 2027-01-01, from a Mac mini with macOS 27.3 to a MacBook Pro as the speaker, with music from Firefox:

| Test | Result |
|---|---|
| Choosing the speaker, volume, listening for gaps | Fine by ear |
| Wi-Fi off on the MacBook, without our own check | The music came back on the Mac mini after 2 minutes |
| The same with our check | Back after 5 to 7 seconds |
| Going back to the speaker by itself after a break of about 16 seconds | About 2 seconds after the network recovered, seen once in the Mac's log |
| Other speakers, such as a HomePod or a TV | Not tested |

`volumutt-airplay --check` inside the app says whether the calls exist on your Mac. To test everything except the speaker,
without hearing anything:
```
scripts/build.sh && scripts/build-app.sh
scripts/engine.sh airplay --seconds 30 \
  --helper "$PWD/build/Volumutt.app/Contents/Helpers/Volumutt AirPlay.app/Contents/MacOS/volumutt-airplay"
```
