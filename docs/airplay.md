# Can one app go to an AirPlay speaker?

**Not with Apple's public interfaces, so Volumutt has no AirPlay button.** Checked on 2026-12-30 in the macOS 27.3 SDK
headers. This is what the headers say. Nothing was tried with a real AirPlay speaker.

| Way | Why it doesn't work |
|---|---|
| Core Audio, which Volumutt plays through | It has a label for AirPlay devices (`kAudioDeviceTransportTypeAirPlay`: "AudioDevices connected via AirPlay"). We found no call that finds or connects a speaker. |
| Apple's AirPlay button, `AVRoutePickerView` | It routes "Media from an AVPlayer, or from an AVSampleBufferAudioRenderer on iOS and tvOS". On the Mac that leaves `AVPlayer`, which plays files and streams, not live sound from another app. |
| Speaking the AirPlay protocol ourselves | Apple doesn't publish it for this use. It would also need network connections, and Volumutt makes none. |

## Still to try
Choose an AirPlay speaker as the Mac's output in Control Centre. If Core Audio then lists it, it should show up in
Volumutt's output menus while it is connected. That would send all other sound there too, unless those apps are set to
another output. This is test 6 in [feasibility.md](feasibility.md).

## To repeat
```
cd "$(xcrun --show-sdk-path)/System/Library/Frameworks"
grep -n "AirPlay" CoreAudio.framework/Headers/*.h
grep -n "@discussion" AVKit.framework/Headers/AVRoutePickerView.h
```
