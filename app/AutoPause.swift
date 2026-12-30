import AppKit
import SwiftUI

/// Pauses Music and Spotify during a call and lets them play on afterwards. Off until the user turns it on, because macOS
/// asks for permission to control each player.
@MainActor
final class AutoPause: ObservableObject {
    static let players = ["com.apple.Music": "Music", "com.spotify.client": "Spotify"]

    static let shared = AutoPause()
    @Published private(set) var on = UserDefaults.standard.bool(forKey: "pauseMusic")
    /// Players that macOS doesn't let us control.
    @Published private(set) var refused: Set<String> = []
    private var timer: Timer?
    private var plan = Plan()
    private var look: () -> MixerView = { MixerView() }

    /// Decides what to do, apart from doing it.
    struct Plan {
        private var inCall = false
        /// Players we paused, and so may start again.
        private(set) var paused: Set<String> = []

        enum Step: Equatable { case pause(String), play(String) }

        mutating func update(inCall now: Bool, playing: Set<String>) -> [Step] {
            defer { inCall = now }
            if now, !inCall { return playing.sorted().map(Step.pause) }
            if !now, inCall {
                defer { paused = [] }
                return paused.sorted().map(Step.play)
            }
            return []
        }

        mutating func didPause(_ id: String) { paused.insert(id) }
    }

    func start(_ look: @escaping () -> MixerView) {
        self.look = look
        schedule()
    }

    func turn(_ on: Bool) {
        self.on = on
        UserDefaults.standard.set(on, forKey: "pauseMusic")
        plan = Plan()
        refused = []
        schedule()
    }

    private func schedule() {
        timer?.invalidate()
        timer = nil
        guard on else { return }
        let t = Timer(timeInterval: 1, repeats: true) { [weak self] _ in MainActor.assumeIsolated { self?.tick() } }
        t.tolerance = 0.3
        RunLoop.main.add(t, forMode: .common)
        timer = t
    }

    private func tick() {
        let v = look()
        let playing = Set(v.apps.filter { $0.playing && Self.players[$0.id] != nil }.map(\.id))
        for step in plan.update(inCall: v.inCall == true, playing: playing) {
            switch step {
            case .pause(let id): if tell(id, from: "playing", to: "pause") { plan.didPause(id) }
            // Only if it is still paused. The user may have stopped or started it.
            case .play(let id): _ = tell(id, from: "paused", to: "play")
            }
        }
    }

    /// Returns whether the player was in the state `from` and did as told.
    private func tell(_ id: String, from: String, to: String) -> Bool {
        // Talking to an app that is closed would open it.
        guard Self.players[id] != nil, !NSRunningApplication.runningApplications(withBundleIdentifier: id).isEmpty else {
            return false
        }
        let script = """
            with timeout of 3 seconds
                tell application id "\(id)"
                    if player state is \(from) then
                        \(to)
                        return true
                    end if
                end tell
            end timeout
            return false
            """
        var error: NSDictionary?
        let r = NSAppleScript(source: script)?.executeAndReturnError(&error)
        if error?[NSAppleScript.errorNumber] as? Int == -1743 { refused.insert(id) } else { refused.remove(id) }
        return error == nil && r?.booleanValue == true
    }
}

struct AutoPauseSetting: View {
    @ObservedObject private var auto = AutoPause.shared

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Toggle("Pause Music and Spotify during calls", isOn: Binding(get: { auto.on }, set: { auto.turn($0) }))
                .toggleStyle(.checkbox)
            if auto.on {
                Text("They play on after the call. macOS asks once if Volumutt may control each of them.")
                    .font(.caption).foregroundStyle(.secondary)
            }
            if !auto.refused.isEmpty {
                let names = auto.refused.compactMap { AutoPause.players[$0] }.sorted().joined(separator: " and ")
                Text("Allow Volumutt to control \(names) under Automation in System Settings.")
                    .font(.caption).foregroundStyle(.orange)
            }
        }
    }
}
