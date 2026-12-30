import AppKit
import ServiceManagement
import SwiftUI

// MARK: - State from the engine

struct Output: Decodable, Equatable, Identifiable {
    let uid: String
    let name: String
    var id: String { uid }
}

struct AppRow: Decodable, Equatable, Identifiable {
    let id: String
    let name: String
    let path: String
    let playing: Bool
    var volume: Float
    var muted: Bool
    let output: Output?
    let outputMissing: Bool
    let level: Float
}

struct MixerView: Decodable, Equatable {
    var apps: [AppRow] = []
    var outputs: [Output] = []
    var defaultOutput = ""
    var needsPermission = false

    static func parse(_ json: Data) -> MixerView? {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return try? d.decode(MixerView.self, from: json)
    }
}

@MainActor
final class Mixer: ObservableObject {
    @Published private(set) var view = MixerView()
    private var engine: OpaquePointer?
    private var timer: Timer?

    /// Without an engine the interface shows `demo`, for screenshots.
    init(demo: MixerView? = nil) {
        if let demo {
            view = demo
            return
        }
        engine = vm_start(Self.settings)
    }

    static var settings: String {
        URL.applicationSupportDirectory.appending(path: "Volumutt/settings.json").path
    }

    func stop() {
        timer?.invalidate()
        if let e = engine { vm_stop(e) }
        engine = nil
    }

    func setVisible(_ on: Bool) {
        guard let e = engine else { return }
        vm_set_visible(e, on)
        timer?.invalidate()
        timer = nil
        guard on else { return }
        refresh()
        let t = Timer(timeInterval: 1.0 / 15, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.refresh() }
        }
        RunLoop.main.add(t, forMode: .common) // keep going while a slider is dragged
        timer = t
    }

    private func refresh() {
        guard let e = engine else { return }
        let s = vm_view(e)
        defer { vm_free(s) }
        if let v = MixerView.parse(Data(bytes: s, count: strlen(s))), v != view { view = v }
    }

    func setVolume(_ app: AppRow, _ v: Float) {
        guard let e = engine else { return }
        vm_set_volume(e, app.id, v)
        if app.muted, v > 0 { vm_set_muted(e, app.id, false) }
        refresh()
    }

    func toggleMute(_ app: AppRow) {
        guard let e = engine else { return }
        vm_set_muted(e, app.id, !app.muted)
        refresh()
    }

    func setOutput(_ app: AppRow, _ uid: String?) {
        guard let e = engine else { return }
        vm_set_output(e, app.id, uid)
        refresh()
    }
}

// MARK: - Interface

struct LevelMeter: View {
    let level: Float

    /// -60 dB is empty, 0 dB is full.
    private var share: CGFloat {
        level > 0.001 ? CGFloat(1 + 20 * log10(level) / 60) : 0
    }

    var body: some View {
        GeometryReader { g in
            Capsule().fill(.quaternary)
            Capsule().fill(level > 0.9 ? Color.orange : Color.green)
                .frame(width: g.size.width * min(max(share, 0), 1))
                .animation(.linear(duration: 0.08), value: share)
        }
        .frame(height: 3)
        .accessibilityHidden(true)
    }
}

struct AppRowView: View {
    let app: AppRow
    @ObservedObject var mixer: Mixer

    private var icon: NSImage { NSWorkspace.shared.icon(forFile: app.path) }

    private var outputLabel: String {
        guard let o = app.output else { return "Default output" }
        return app.outputMissing ? "\(o.name) (not connected)" : o.name
    }

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            Image(nsImage: icon).resizable().frame(width: 30, height: 30)
                .opacity(app.playing ? 1 : 0.5)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 4) {
                HStack {
                    Text(app.name).fontWeight(.medium).lineLimit(1)
                    Spacer()
                    outputMenu
                }
                HStack(spacing: 8) {
                    Button { mixer.toggleMute(app) } label: {
                        Image(systemName: app.muted ? "speaker.slash.fill" : "speaker.wave.2.fill")
                            .frame(width: 18)
                            .foregroundStyle(app.muted ? Color.red : Color.secondary)
                    }
                    .buttonStyle(.plain)
                    .help(app.muted ? "Unmute" : "Mute")
                    .accessibilityLabel(app.muted ? "Unmute \(app.name)" : "Mute \(app.name)")
                    Slider(value: Binding(get: { app.volume }, set: { mixer.setVolume(app, $0) }), in: 0...1)
                        .controlSize(.small)
                        .opacity(app.muted ? 0.4 : 1)
                        .accessibilityLabel("Volume of \(app.name)")
                    Text("\(Int((app.volume * 100).rounded()))%")
                        .font(.caption).monospacedDigit().foregroundStyle(.secondary)
                        .frame(width: 36, alignment: .trailing)
                }
                LevelMeter(level: app.level)
            }
        }
        .padding(.vertical, 6)
    }

    private var outputMenu: some View {
        Menu {
            choice("Default output", nil)
            Divider()
            ForEach(mixer.view.outputs) { choice($0.name, $0.uid) }
            if let o = app.output, app.outputMissing { choice("\(o.name) (not connected)", o.uid) }
        } label: {
            Text(outputLabel).font(.caption).lineLimit(1)
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .foregroundStyle(app.outputMissing ? Color.orange : Color.secondary)
        .help(app.outputMissing ? "Playing on the default output until it returns" : "Where \(app.name) plays")
        .accessibilityLabel("Output of \(app.name): \(outputLabel)")
    }

    private func choice(_ name: String, _ uid: String?) -> some View {
        Toggle(name, isOn: Binding(get: { app.output?.uid == uid }, set: { _ in mixer.setOutput(app, uid) }))
    }
}

struct PermissionNote: View {
    private let settings = URL(
        string: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")!

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Label("Volumutt can't hear your apps yet", systemImage: "exclamationmark.triangle.fill")
                .fontWeight(.medium)
            Text("If something is playing now, allow Volumutt under System Audio Recording, then open it again. Until then your apps play as usual. Sound never leaves this Mac.")
                .font(.caption).foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            Button("Open System Settings") { NSWorkspace.shared.open(settings) }.controlSize(.small)
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(.orange.opacity(0.12), in: RoundedRectangle(cornerRadius: 8))
    }
}

struct LoginToggle: View {
    @State private var on = SMAppService.mainApp.status == .enabled

    var body: some View {
        Toggle("Open at login", isOn: $on)
            .toggleStyle(.checkbox)
            .onChange(of: on) { _, want in
                guard want != (SMAppService.mainApp.status == .enabled) else { return }
                do {
                    if want { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() }
                } catch {
                    on = SMAppService.mainApp.status == .enabled
                }
            }
    }
}

struct Panel: View {
    @ObservedObject var mixer: Mixer

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if mixer.view.needsPermission { PermissionNote() }
            if mixer.view.apps.isEmpty {
                VStack(spacing: 6) {
                    Image(systemName: "speaker.wave.2").font(.title2)
                    Text("Nothing is playing")
                    Text("Apps appear here when they make a sound.").font(.caption)
                }
                .foregroundStyle(.secondary)
                .frame(maxWidth: .infinity)
                .padding(.vertical, 24)
            } else if mixer.view.apps.count > 6 {
                ScrollView { rows }.frame(height: 420)
            } else {
                rows
            }
            Divider()
            HStack {
                LoginToggle()
                Spacer()
                Button("Quit") { NSApp.terminate(nil) }.keyboardShortcut("q")
            }
            .controlSize(.small)
        }
        .padding(12)
        .frame(width: 340)
        .background(WindowWatcher { mixer.setVisible($0) })
    }

    private var rows: some View {
        VStack(spacing: 0) {
            ForEach(mixer.view.apps) { AppRowView(app: $0, mixer: mixer) }
        }
    }
}

/// Tells when the window that holds this view appears on screen or leaves it.
struct WindowWatcher: NSViewRepresentable {
    let changed: @MainActor (Bool) -> Void

    final class Watcher: NSView {
        var changed: (@MainActor (Bool) -> Void)?
        private var last = false

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            let c = NotificationCenter.default
            c.removeObserver(self)
            if let window {
                c.addObserver(self, selector: #selector(look),
                              name: NSWindow.didChangeOcclusionStateNotification, object: window)
            }
            look()
        }

        @objc private func look() {
            let now = window?.occlusionState.contains(.visible) ?? false
            if now != last {
                last = now
                changed?(now)
            }
        }
    }

    func makeNSView(context: Context) -> Watcher {
        let v = Watcher()
        v.changed = changed
        return v
    }

    func updateNSView(_ v: Watcher, context: Context) {}
}

// MARK: - App

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    static let mixer = Mixer()

    func applicationWillTerminate(_ notification: Notification) {
        Self.mixer.stop()
    }
}

struct VolumuttApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate

    var body: some Scene {
        MenuBarExtra("Volumutt", systemImage: "slider.horizontal.3") {
            Panel(mixer: AppDelegate.mixer)
        }
        .menuBarExtraStyle(.window)
    }
}

/// `--snapshot STATE.json OUT.png` draws the interface from made-up state, without starting the engine.
@MainActor
func snapshot(_ state: String, _ out: String) -> Bool {
    guard let json = FileManager.default.contents(atPath: state), let demo = MixerView.parse(json) else { return false }
    let host = NSHostingView(rootView: Panel(mixer: Mixer(demo: demo)).background(Color(nsColor: .windowBackgroundColor)))
    let window = NSWindow(contentRect: .zero, styleMask: .borderless, backing: .buffered, defer: false)
    window.contentView = host
    window.setContentSize(host.fittingSize)
    host.layoutSubtreeIfNeeded()
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.5))
    guard let rep = host.bitmapImageRepForCachingDisplay(in: host.bounds) else { return false }
    host.cacheDisplay(in: host.bounds, to: rep)
    return FileManager.default.createFile(atPath: out, contents: rep.representation(using: .png, properties: [:]))
}

@main
enum Main {
    @MainActor
    static func main() {
        let a = CommandLine.arguments
        if a.count == 4, a[1] == "--snapshot" {
            _ = NSApplication.shared
            exit(snapshot(a[2], a[3]) ? 0 : 1)
        }
        if a.count == 2, a[1] == "doctor" {
            exit(vm_doctor(Mixer.settings) ? 0 : 1)
        }
        VolumuttApp.main()
    }
}
