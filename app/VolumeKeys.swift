import AppKit
import SwiftUI

/// Hears the Mac's volume keys, for monitors that have no volume of their own. macOS itself does nothing with the keys then.
/// Needs the Input Monitoring permission, so it stays off until the user turns it on. It only listens, and passes over
/// every other key without looking at it.
@MainActor
final class VolumeKeys: ObservableObject {
    enum Key: Int { case up = 0, down = 1, mute = 7 } // NX_KEYTYPE_SOUND_UP, _SOUND_DOWN and _MUTE

    static let shared = VolumeKeys()
    @Published private(set) var on = UserDefaults.standard.bool(forKey: "volumeKeys")
    /// Turned on, but macOS doesn't let us hear the keys yet.
    @Published private(set) var needsPermission = false
    private var press: (Key) -> Void = { _ in }
    private var tap: CFMachPort?
    private var source: CFRunLoopSource?

    func start(_ press: @escaping (Key) -> Void) {
        self.press = press
        if on { listen() }
    }

    func turn(_ on: Bool) {
        self.on = on
        UserDefaults.standard.set(on, forKey: "volumeKeys")
        if on {
            if !CGPreflightListenEventAccess() {
                // macOS asks only once, with its own button to System Settings. After that, we open the page ourselves.
                let asked = UserDefaults.standard.bool(forKey: "askedForKeys")
                UserDefaults.standard.set(true, forKey: "askedForKeys")
                if !CGRequestListenEventAccess(), asked { PrivacyPage.inputMonitoring.open() }
            }
            listen()
        } else {
            stop()
        }
    }

    private func stop() {
        if let source { CFRunLoopRemoveSource(CFRunLoopGetMain(), source, .commonModes) }
        if let tap { CFMachPortInvalidate(tap) }
        (tap, source, needsPermission) = (nil, nil, false)
    }

    private func listen() {
        guard tap == nil else { return }
        guard CGPreflightListenEventAccess() else { return needsPermission = true }
        // Media keys come as "system defined" events. Ordinary typing is a different kind and never reaches us.
        let kind = CGEventMask(1) << NSEvent.EventType.systemDefined.rawValue
        tap = CGEvent.tapCreate(tap: .cgSessionEventTap, place: .tailAppendEventTap, options: .listenOnly,
                                eventsOfInterest: kind, callback: { _, type, event, _ in
            MainActor.assumeIsolated { VolumeKeys.shared.got(type, event) }
            return Unmanaged.passUnretained(event)
        }, userInfo: nil)
        guard let tap else { return needsPermission = true }
        needsPermission = false
        source = CFMachPortCreateRunLoopSource(nil, tap, 0)
        CFRunLoopAddSource(CFRunLoopGetMain(), source, .commonModes)
    }

    private func got(_ type: CGEventType, _ event: CGEvent) {
        if type == .tapDisabledByTimeout, let tap { return CGEvent.tapEnable(tap: tap, enable: true) }
        guard type.rawValue == NSEvent.EventType.systemDefined.rawValue, let e = NSEvent(cgEvent: event),
              let k = Self.key(subtype: Int(e.subtype.rawValue), data: e.data1) else { return }
        press(k)
    }

    /// Subtype 8 holds the key in the upper half of `data`, and 0xA in the second byte when it goes down.
    nonisolated static func key(subtype: Int, data: Int) -> Key? {
        guard subtype == 8, (data >> 8) & 0xFF == 0x0A else { return nil }
        return Key(rawValue: (data >> 16) & 0xFFFF)
    }
}

struct VolumeKeysToggle: View {
    @ObservedObject private var keys = VolumeKeys.shared

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Toggle("Use the volume keys while this is the default output", isOn: Binding(
                get: { keys.on }, set: { keys.turn($0) }))
                .toggleStyle(.checkbox).font(.caption)
            if keys.needsPermission {
                Text("Allow Volumutt under Input Monitoring in System Settings, then open it again. It only listens for the volume keys.")
                    .font(.caption).foregroundStyle(.orange)
                    .fixedSize(horizontal: false, vertical: true)
                SettingsButton(page: .inputMonitoring)
            }
        }
    }
}
