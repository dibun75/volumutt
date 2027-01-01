import AppKit
import ServiceManagement
import SwiftUI
import UniformTypeIdentifiers

// MARK: - State from the engine

struct Output: Decodable, Equatable, Identifiable {
    let uid: String
    let name: String
    var systemName: String? = nil
    var hidden: Bool? = false
    var volume: Float? = nil
    var max: Float? = nil
    var eq: Bands? = nil
    var correction: Correction? = nil
    /// Our own volume, for an output that has none.
    var soft: Float? = nil
    var id: String { uid }
}

/// Sent as a pair: the name and whether it is on.
struct Correction: Decodable, Equatable {
    let name: String
    let on: Bool

    init(from d: Decoder) throws {
        var c = try d.unkeyedContainer()
        name = try c.decode(String.self)
        on = try c.decode(Bool.self)
    }
}

struct AppRow: Decodable, Equatable, Identifiable {
    let id: String
    let name: String
    let path: String
    let running: Bool
    let playing: Bool
    var volume: Float
    var muted: Bool
    var boost: Bool? = false
    /// Right end of the slider.
    var top: Float { boost == true ? 2 : 1 }
    var balance: Float? = 0
    var eq: Bands? = nil
    var even: Bool? = false
    var clean: Bool? = false
    var pinned: Bool? = false
    var ignored: Bool? = false
    let output: Output?
    let outputMissing: Bool
    var also: [Output]? = []
    var playsOn: String? = nil
    var level: Float
    var recording: RecordingRow? = nil
}

struct RecordingRow: Decodable, Equatable {
    let path: String
    var seconds: Double
    let lost: Double
    let problem: String?
}

struct Duck: Codable, Equatable {
    var on = false
    var level: Float = 0.5
}

struct SceneRow: Decodable, Equatable, Identifiable {
    let name: String
    let active: Bool
    var id: String { name }
}

struct MixerView: Decodable, Equatable {
    var apps: [AppRow] = []
    var outputs: [Output] = []
    var defaultOutput = ""
    var needsPermission = false
    var inCall: Bool? = false
    var micMuted: Bool? = false
    var micOpen: [String]? = []
    var duck: Duck? = Duck()
    var order: [Output]? = []
    var scenes: [SceneRow]? = []
    /// This copy can play one app on an AirPlay speaker.
    var airplay: Bool? = false

    var ignored: [AppRow] { apps.filter { $0.ignored == true } }
    /// Apps with their own controls: the ones that are open, and pinned ones even when they are not.
    var listed: [AppRow] { apps.filter { ($0.running || $0.pinned == true || $0.recording != nil) && $0.ignored != true } }
    /// Closed apps with saved settings.
    var away: [AppRow] { apps.filter { !$0.running && $0.pinned != true && $0.recording == nil && $0.ignored != true } }

    /// Playing apps that come out of this output right now.
    func playing(on o: Output) -> [AppRow] {
        apps.filter { a in
            a.playing && ((a.playsOn ?? defaultOutput) == o.uid || a.also?.contains { $0.uid == o.uid } == true)
        }
    }
}

struct Finding: Decodable, Equatable {
    let ok: Bool
    let text: String
}

func parse<T: Decodable>(_ json: Data) -> T? {
    let d = JSONDecoder()
    d.keyDecodingStrategy = .convertFromSnakeCase
    return try? d.decode(T.self, from: json)
}

/// Reads JSON made by the engine and frees it.
func take<T: Decodable>(_ s: UnsafeMutablePointer<CChar>) -> T? {
    defer { vm_free(s) }
    return parse(Data(bytes: s, count: strlen(s)))
}

/// What changes many times a second. Kept out of `Mixer.view`, because a menu that is redrawn while it is open flickers.
@MainActor
final class Meters: ObservableObject {
    @Published fileprivate(set) var level: [String: Float] = [:]
    @Published fileprivate(set) var recorded: [String: Double] = [:]

    /// Moves the fast numbers out of `v`.
    fileprivate func take(from v: inout MixerView) {
        var l: [String: Float] = [:], r: [String: Double] = [:]
        for i in v.apps.indices {
            l[v.apps[i].id] = v.apps[i].level
            v.apps[i].level = 0
            if let s = v.apps[i].recording?.seconds {
                r[v.apps[i].id] = s
                v.apps[i].recording?.seconds = 0
            }
        }
        if l != level { level = l }
        if r != recorded { recorded = r }
    }
}

@MainActor
final class Mixer: ObservableObject {
    @Published private(set) var view = MixerView()
    let meters = Meters()
    /// What went wrong with the last command, for the user.
    @Published var problem: String?
    private var engine: OpaquePointer?
    private var timer: Timer?
    private var beforeMute: [String: Float] = [:]
    /// The parts of the interface on screen: the menu bar panel, the window or both.
    private var showing: Set<String> = []

    /// Without an engine the interface shows `demo`, for screenshots.
    init(demo: MixerView? = nil) {
        if var demo {
            meters.take(from: &demo)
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

    func setVisible(_ part: String, _ visible: Bool) {
        if visible { showing.insert(part) } else { showing.remove(part) }
        let on = !showing.isEmpty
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
        guard var v: MixerView = take(vm_view(e)) else { return }
        meters.take(from: &v)
        if v != view { view = v }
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

    func reset(_ app: AppRow) {
        guard let e = engine else { return }
        vm_reset(e, app.id)
        refresh()
    }

    /// Sends a change to the engine as JSON. `name` is one of the engine's commands.
    @discardableResult
    func command(_ name: String, _ fields: [String: Any] = [:]) -> Bool {
        var all = fields
        all["do"] = name
        guard let e = engine, let d = try? JSONSerialization.data(withJSONObject: all),
              let json = String(data: d, encoding: .utf8) else { return false }
        defer { refresh() }
        guard let p = vm_command(e, json) else { return true }
        problem = String(cString: p)
        vm_free(p)
        return false
    }

    /// The app in front, if it has made sound. The view is fresh even while nothing is on screen.
    private func front() -> AppRow? {
        guard let f = NSWorkspace.shared.frontmostApplication else { return nil }
        refresh()
        return view.listed.first { $0.id == f.bundleIdentifier || $0.path == f.bundleURL?.path }
    }

    func perform(_ a: Action) {
        if a == .panel { return Panel.open() }
        if a == .mic { return toggleMic() }
        guard let app = front() else { return NSSound.beep() }
        switch a {
        case .louder: nudge(app.id, 0.05)
        case .quieter: nudge(app.id, -0.05)
        case .mute: toggleMute(app)
        case .mic, .panel: break
        }
    }

    /// Moves a volume by a small step from where it is now.
    func nudge(_ id: String, _ by: Float) {
        guard let app = view.apps.first(where: { $0.id == id }) else { return }
        setVolume(app, min(max(app.volume + by, 0), app.top))
    }

    /// Does what a link or a Shortcuts action asks. `false` if there is no such app or scene.
    func follow(_ l: Link) -> Bool {
        refresh()
        func find(_ name: String) -> AppRow? {
            let known = view.apps.filter { $0.ignored != true }
            return known.first { $0.id == name || $0.name.localizedCaseInsensitiveCompare(name) == .orderedSame }
        }
        switch l {
        case .volume(let name, let to):
            guard let app = find(name) else { return false }
            setVolume(app, to)
        case .mute(let name, let on):
            guard let app = find(name) else { return false }
            if on != app.muted { toggleMute(app) }
        case .scene(let name):
            guard let s = view.scenes?.first(where: { $0.name.localizedCaseInsensitiveCompare(name) == .orderedSame })
            else { return false }
            useScene(s.name)
        case .muteMicrophones: command("mute_mic", ["on": true])
        case .open: MenuBarIcon.openMain()
        }
        return true
    }

    func setBands(app: String, _ b: Bands) { command("app_eq", ["app": app, "eq": b.json]) }
    func setBands(output: String, _ b: Bands) { command("output_eq", ["uid": output, "eq": b.json]) }

    /// Lets the user pick a correction file for this output. It is read from this Mac, nothing is downloaded.
    func importCorrection(_ o: Output) {
        let p = NSOpenPanel()
        p.allowedContentTypes = [.plainText]
        p.message = "Choose a parametric equaliser file for \(o.name), such as ParametricEQ.txt from AutoEq."
        guard p.runModal() == .OK, let url = p.url else { return }
        guard let size = try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize, size < 100_000,
              let text = try? String(contentsOf: url, encoding: .utf8) else {
            problem = "That file can't be read as text."
            return
        }
        // AutoEq names its files after the headphones, followed by the kind of file.
        let name = url.deletingPathExtension().lastPathComponent.replacingOccurrences(of: " ParametricEQ", with: "")
        command("import_correction", ["uid": o.uid, "name": name, "text": text])
    }

    func setSoft(_ uid: String, _ to: Float?) {
        command("output_volume", to.map { ["uid": uid, "to": $0] } ?? ["uid": uid])
    }

    /// One press of a volume key. Only for a default output that has no volume of its own.
    func key(_ k: VolumeKeys.Key) {
        refresh()
        guard let o = view.outputs.first(where: { $0.uid == view.defaultOutput }), o.volume == nil, let v = o.soft
        else { return }
        switch k {
        case .up: setSoft(o.uid, min(v + 1 / 16, 1))
        case .down: setSoft(o.uid, max(v - 1 / 16, 0))
        case .mute:
            // The volume from before the mute, or a careful one.
            if v > 0 { beforeMute[o.uid] = v }
            setSoft(o.uid, v > 0 ? 0 : beforeMute[o.uid] ?? 0.25)
        }
    }

    /// A fresh view, also while nothing is on screen.
    func now() -> MixerView {
        refresh()
        return view
    }

    /// Asks where to save, then records what the app plays from now on.
    func record(_ app: AppRow) {
        let p = NSSavePanel()
        p.allowedContentTypes = [.wav]
        let f = DateFormatter()
        f.dateFormat = "yyyy-MM-dd HH.mm.ss"
        p.nameFieldStringValue = "\(app.name) \(f.string(from: Date())).wav"
        p.message = "Records \(app.name) as it plays, before Volumutt's volume and equaliser. Pauses are left out."
        p.directoryURL = FileManager.default.urls(for: .musicDirectory, in: .userDomainMask).first
        NSApp.activate(ignoringOtherApps: true)
        guard p.runModal() == .OK, let url = p.url else { return }
        command("record", ["app": app.id, "path": url.path])
    }

    func stopRecording(_ app: AppRow) {
        guard let r = app.recording else { return }
        let seconds = meters.recorded[app.id] ?? 0
        command("stop_recording", ["app": app.id])
        if seconds > 0 { NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: r.path)]) }
    }

    func toggleMic() { command("mute_mic") }

    func useScene(_ name: String) { command("use_scene", ["name": name]) }

    static func examine() -> [Finding] { take(vm_doctor(settings)) ?? [] }

    func setOutput(_ app: AppRow, _ uid: String?) {
        guard let e = engine else { return }
        vm_set_output(e, app.id, uid)
        refresh()
    }
}

// MARK: - Interface

@MainActor
enum Icons {
    private static var apps: [String: NSImage] = [:]

    static func of(_ app: AppRow) -> NSImage {
        if let i = apps[app.id] { return i }
        let path = app.path.isEmpty
            ? NSWorkspace.shared.urlForApplication(withBundleIdentifier: app.id)?.path ?? "" : app.path
        let i = NSWorkspace.shared.icon(forFile: path)
        apps[app.id] = i
        return i
    }

    static let micMuted: NSImage = {
        let i = NSImage(systemSymbolName: "mic.slash.fill", accessibilityDescription: nil) ?? NSImage()
        i.isTemplate = true
        return i
    }()

    /// One colour, so macOS can tint it for light and dark menu bars.
    static let menuBar: NSImage = {
        let i = Bundle.main.url(forResource: "menubar", withExtension: "svg").flatMap(NSImage.init(contentsOf:))
            ?? NSImage(systemSymbolName: "slider.vertical.3", accessibilityDescription: nil) ?? NSImage()
        i.size = NSSize(width: 18, height: 18)
        i.isTemplate = true
        return i
    }()
}

struct LevelMeter: View {
    let app: String
    @ObservedObject var meters: Meters
    private var level: Float { meters.level[app] ?? 0 }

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

struct RecordedTime: View {
    let app: String
    @ObservedObject var meters: Meters

    var body: some View {
        Text("Recording " + Duration.seconds(meters.recorded[app] ?? 0).formatted(.time(pattern: .hourMinuteSecond)))
            .monospacedDigit()
    }
}

struct AppRowView: View {
    let app: AppRow
    @ObservedObject var mixer: Mixer
    @State private var showsMore = false
    @State private var showsEq = false

    private var outputLabel: String {
        guard let o = app.output else { return "Default output" }
        return app.outputMissing ? standIn : o.name
    }

    /// Where the app plays while its own output is away.
    private var standIn: String {
        let uid = app.playsOn ?? mixer.view.defaultOutput
        return mixer.view.outputs.first { $0.uid == uid }?.name ?? "Default output"
    }

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            Image(nsImage: Icons.of(app)).resizable().frame(width: 30, height: 30)
                .opacity(app.playing ? 1 : 0.5)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 4) {
                HStack {
                    Text(app.name).fontWeight(.medium).lineLimit(1)
                    if app.pinned == true {
                        Image(systemName: "pin.fill").font(.caption2).foregroundStyle(.secondary).accessibilityLabel("Pinned")
                    }
                    Spacer()
                    outputMenu
                    moreMenu
                }
                HStack(spacing: 8) {
                    Button { mixer.toggleMute(app) } label: {
                        Image(systemName: app.muted ? "speaker.slash.fill" : "speaker.wave.2.fill")
                            .frame(width: 18, height: 14) // the two pictures differ in height, the row must not
                            .foregroundStyle(app.muted ? Color.red : Color.secondary)
                    }
                    .buttonStyle(.plain)
                    .help(app.muted ? "Unmute" : "Mute")
                    .accessibilityLabel(app.muted ? "Unmute \(app.name)" : "Mute \(app.name)")
                    Slider(value: Binding(get: { app.volume }, set: { mixer.setVolume(app, $0) }), in: 0...app.top)
                        .controlSize(.small)
                        .opacity(app.muted ? 0.4 : 1)
                        .modifier(ScrollSteps { mixer.nudge(app.id, $0) })
                        .accessibilityLabel("Volume of \(app.name)")
                    Text("\(Int((app.volume * 100).rounded()))%")
                        .font(.caption).monospacedDigit().foregroundStyle(.secondary)
                        .frame(width: 36, alignment: .trailing)
                }
                LevelMeter(app: app.id, meters: mixer.meters)
                if let r = app.recording {
                    HStack(spacing: 6) {
                        Image(systemName: "record.circle.fill").foregroundStyle(.red).accessibilityHidden(true)
                        RecordedTime(app: app.id, meters: mixer.meters)
                        Spacer()
                        Button("Stop") { mixer.stopRecording(app) }
                    }
                    .font(.caption).controlSize(.small)
                    if let p = r.problem ?? (r.lost > 0 ? "The disk was too slow. \(r.lost.formatted(.number.precision(.fractionLength(1)))) s are missing." : nil) {
                        Text(p).font(.caption).foregroundStyle(.orange)
                    }
                }
                if showsEq { BandsView(bands: app.eq ?? Bands()) { mixer.setBands(app: app.id, $0) } }
                if showsMore || (app.balance ?? 0) != 0 { BalanceSlider(app: app, mixer: mixer) }
                if let o = app.output, app.outputMissing {
                    Text(o.uid == "airplay"
                        ? "No answer from the AirPlay speaker. Using \(standIn). If it doesn't return by itself, choose it again under AirPlay speaker…"
                        : "\(o.name) not connected. Using \(standIn) until it returns.")
                        .font(.caption).foregroundStyle(.orange)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .padding(.vertical, 6)
    }

    private var moreMenu: some View {
        Menu {
            AppSwitch(.clean, app, mixer)
            AppSwitch(.even, app, mixer)
            Toggle("Show balance", isOn: $showsMore)
            Toggle("Show equaliser", isOn: $showsEq)
            AppSwitch(.boost, app, mixer)
            if app.recording == nil { Button("Record…") { mixer.record(app) } }
            AppSwitch(.pin, app, mixer)
            Button("Ignore this app") { mixer.command("ignore", ["app": app.id, "on": true]) }
            Button("Back to normal") { mixer.command("reset_app", ["app": app.id]) }
        } label: {
            Image(systemName: "ellipsis.circle")
        }
        .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
        .accessibilityLabel("More for \(app.name)")
    }

    private var outputMenu: some View {
        Menu {
            choice("Default output", nil)
            Divider()
            ForEach(mixer.view.outputs.filter { $0.hidden != true || $0.uid == app.output?.uid }) { choice($0.name, $0.uid) }
            if let o = app.output, app.outputMissing { choice("\(o.name) (not connected)", o.uid) }
            if mixer.view.airplay == true { AirPlayButton(app: app, mixer: mixer) }
            let also = app.also ?? []
            let more = mixer.view.outputs.filter { $0.uid != app.playsOn && ($0.hidden != true || also.contains($0)) }
                + also.filter { a in !mixer.view.outputs.contains { $0.uid == a.uid } }
            if !more.isEmpty {
                Menu("Play here as well") {
                    ForEach(more) { o in
                        Toggle(o.name, isOn: Binding(
                            get: { also.contains { $0.uid == o.uid } },
                            set: { mixer.command("also", ["app": app.id, "uid": o.uid, "on": $0]) }))
                    }
                }
            }
        } label: {
            Text(outputLabel + (app.also?.isEmpty == false ? " + \(app.also!.count)" : "")).font(.caption).lineLimit(1)
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .foregroundStyle(app.outputMissing ? Color.orange : Color.secondary)
        .help(app.outputMissing ? "Playing on \(standIn) until \(app.output?.name ?? "it") returns" : "Where \(app.name) plays")
        .accessibilityLabel("Output of \(app.name): \(outputLabel)")
    }

    private func choice(_ name: String, _ uid: String?) -> some View {
        Toggle(name, isOn: Binding(get: { app.output?.uid == uid }, set: { _ in mixer.setOutput(app, uid) }))
    }
}

/// Opens the window with the speaker menu. The app moves once a speaker is chosen there.
struct AirPlayButton: View {
    let app: AppRow
    let mixer: Mixer

    var body: some View {
        let on = mixer.view.outputs.contains { $0.uid == "airplay" }
        Button(on ? "Change AirPlay speaker…" : "AirPlay speaker…") { mixer.command("air_play", ["app": app.id]) }
    }
}

/// One on-off option of an app, for its menu and for Settings.
struct AppSwitch: View {
    enum Kind: String { case clean, even, boost, pin }
    let kind: Kind
    let app: AppRow
    let mixer: Mixer

    init(_ kind: Kind, _ app: AppRow, _ mixer: Mixer) { (self.kind, self.app, self.mixer) = (kind, app, mixer) }

    private var name: String {
        switch kind {
        case .clean: "Reduce background noise"
        case .even: "Even out loudness"
        case .boost: "Allow up to 200%"
        case .pin: "Pin to the top"
        }
    }

    private var on: Bool {
        switch kind {
        case .clean: app.clean == true
        case .even: app.even == true
        case .boost: app.boost == true
        case .pin: app.pinned == true
        }
    }

    var body: some View {
        Toggle(name, isOn: Binding(get: { on }, set: { mixer.command(kind.rawValue, ["app": app.id, "on": $0]) }))
    }
}

struct BalanceSlider: View {
    let app: AppRow
    @ObservedObject var mixer: Mixer

    var body: some View {
        HStack(spacing: 6) {
            Text("L").font(.caption).foregroundStyle(.secondary)
            Slider(value: Binding(get: { app.balance ?? 0 },
                                  set: { mixer.command("balance", ["app": app.id, "to": $0]) }), in: -1...1)
                .controlSize(.mini)
                .accessibilityLabel("Left-right balance of \(app.name)")
            Text("R").font(.caption).foregroundStyle(.secondary)
        }
    }
}

/// A page of System Settings > Privacy & Security.
enum PrivacyPage: String {
    case audio = "Privacy_ScreenCapture", inputMonitoring = "Privacy_ListenEvent", automation = "Privacy_Automation"

    @MainActor func open() {
        NSWorkspace.shared.open(URL(string: "x-apple.systempreferences:com.apple.preference.security?" + rawValue)!)
    }
}

/// Opens the right page, so nobody has to look for it.
struct SettingsButton: View {
    let page: PrivacyPage

    var body: some View {
        Button("Open System Settings") { page.open() }.controlSize(.small)
    }
}

struct PermissionNote: View {
    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Label("Volumutt can't hear your apps yet", systemImage: "exclamationmark.triangle.fill")
                .fontWeight(.medium)
            Text("If something is playing now, allow Volumutt under System Audio Recording, then open it again. Until then your apps play as usual. Sound stays on this Mac, unless you choose an AirPlay speaker.")
                .font(.caption).foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            SettingsButton(page: .audio)
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(.orange.opacity(0.12), in: RoundedRectangle(cornerRadius: 8))
    }
}

/// One switch for every microphone on the Mac.
struct MicButton: View {
    @ObservedObject var mixer: Mixer

    var body: some View {
        let muted = mixer.view.micMuted == true
        VStack(alignment: .leading, spacing: 4) {
            Button { mixer.toggleMic() } label: {
                Label(muted ? "Microphones muted" : "Mute microphones", systemImage: muted ? "mic.slash.fill" : "mic.fill")
            }
            .tint(muted ? .red : nil)
            if muted, let open = mixer.view.micOpen, !open.isEmpty {
                Text("Still on, because it can't be muted: \(open.joined(separator: ", "))")
                    .font(.caption).foregroundStyle(.orange)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }
}

struct LoginToggle: View {
    @State private var on = SMAppService.mainApp.status == .enabled
    /// Turned on here, but switched off under Login Items in System Settings.
    @State private var blocked = SMAppService.mainApp.status == .requiresApproval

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
                blocked = SMAppService.mainApp.status == .requiresApproval
            }
        if blocked {
            Text("Turn Volumutt on under Login Items in System Settings.")
                .font(.caption).foregroundStyle(.orange)
            Button("Open System Settings") { SMAppService.openSystemSettingsLoginItems() }.controlSize(.small)
        }
    }
}

struct Nothing: View {
    var body: some View {
        VStack(spacing: 6) {
            Image(systemName: "speaker.wave.2").font(.title2)
            Text("Nothing is playing")
            Text("Apps appear here when they make a sound.").font(.caption)
        }
        .foregroundStyle(.secondary)
        .frame(maxWidth: .infinity)
        .padding(.vertical, 24)
    }
}

/// The menu bar icon. Always there, so it also keeps the way to open the window for code outside the interface.
struct MenuBarIcon: View {
    @MainActor static var openMain: () -> Void = {}
    @ObservedObject var mixer: Mixer
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        let muted = mixer.view.micMuted == true
        Image(nsImage: muted ? Icons.micMuted : Icons.menuBar)
            .accessibilityLabel(muted ? "Volumutt, microphones muted" : "Volumutt")
            .onAppear {
                Self.openMain = {
                    openWindow(id: "main")
                    NSApp.activate(ignoringOtherApps: true)
                }
            }
    }
}

/// The panel under the menu bar icon.
struct Panel: View {
    /// Clicks our menu bar icon, or opens the window when the icon is hidden or can't be found.
    @MainActor static func open() {
        func button(_ v: NSView?) -> NSStatusBarButton? {
            (v as? NSStatusBarButton) ?? v?.subviews.lazy.compactMap(button).first
        }
        if let b = NSApp.windows.lazy.compactMap({ button($0.contentView?.superview ?? $0.contentView) }).first {
            b.performClick(nil)
        } else {
            MenuBarIcon.openMain()
        }
    }

    @ObservedObject var mixer: Mixer

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if mixer.view.needsPermission { PermissionNote() }
            if mixer.view.listed.isEmpty {
                Nothing()
            } else if mixer.view.listed.count > 6 {
                ScrollView { rows }.frame(height: 420)
            } else {
                rows
            }
            Divider()
            MicButton(mixer: mixer).controlSize(.small)
            HStack {
                Button("Open Volumutt") { MenuBarIcon.openMain() }
                let scenes = mixer.view.scenes ?? []
                if !scenes.isEmpty {
                    Menu(scenes.first(where: \.active)?.name ?? "Scenes") {
                        ForEach(scenes) { s in
                            Toggle(s.name, isOn: Binding(get: { s.active }, set: { _ in mixer.useScene(s.name) }))
                        }
                    }
                    .fixedSize()
                    .accessibilityLabel("Scenes")
                }
                Spacer()
                Button("Quit") { NSApp.terminate(nil) }.keyboardShortcut("q")
            }
            .controlSize(.small)
        }
        .padding(12)
        .frame(width: 340)
        .background(WindowWatcher { mixer.setVisible("panel", $0) })
    }

    private var rows: some View {
        VStack(spacing: 0) {
            ForEach(mixer.view.listed) { AppRowView(app: $0, mixer: mixer) }
        }
    }
}

// MARK: - Window

enum Page: String, CaseIterable, Identifiable {
    case apps = "Apps", outputs = "Outputs", scenes = "Scenes", checkup = "Check-up", settings = "Settings"
    var id: String { rawValue }
    var symbol: String {
        switch self {
        case .apps: "slider.horizontal.3"
        case .outputs: "hifispeaker"
        case .scenes: "square.stack"
        case .checkup: "stethoscope"
        case .settings: "gearshape"
        }
    }
}

struct MainWindow: View {
    @ObservedObject var mixer: Mixer
    @State var page: Page = .apps

    var body: some View {
        HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 8) {
                    Image(nsImage: NSApp.applicationIconImage).resizable().frame(width: 40, height: 40)
                        .accessibilityHidden(true)
                    Text("Volumutt").font(.headline)
                }
                .padding(.bottom, 10)
                ForEach(Page.allCases) { p in
                    Button { page = p } label: {
                        Label(p.rawValue, systemImage: p.symbol)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(.vertical, 6).padding(.horizontal, 8)
                            .background(page == p ? Color.accentColor.opacity(0.2) : .clear,
                                        in: RoundedRectangle(cornerRadius: 6))
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityAddTraits(page == p ? .isSelected : [])
                }
                Spacer()
            }
            .padding(14)
            .frame(width: 180)
            .background(.quaternary.opacity(0.4))
            Divider()
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    Text(page.rawValue).font(.title2.bold())
                    switch page {
                    case .apps: AppsPage(mixer: mixer)
                    case .outputs: OutputsPage(mixer: mixer)
                    case .scenes: ScenesPage(mixer: mixer)
                    case .checkup: CheckupPage()
                    case .settings: SettingsPage(mixer: mixer)
                    }
                }
                .padding(20)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .frame(minWidth: 640, minHeight: 420)
        .alert("That didn't work", isPresented: Binding(
            get: { mixer.problem != nil }, set: { if !$0 { mixer.problem = nil } })) {} message: {
            Text(mixer.problem ?? "")
        }
    }
}

struct AppsPage: View {
    @ObservedObject var mixer: Mixer

    var body: some View {
        let away = mixer.view.away, ignored = mixer.view.ignored
        if mixer.view.needsPermission { PermissionNote() }
        if mixer.view.listed.isEmpty { Nothing() }
        ForEach(mixer.view.listed) { AppRowView(app: $0, mixer: mixer) }
        if !away.isEmpty {
            Divider()
            Text("Not running").font(.headline)
            Text("Volumutt uses these settings as soon as the app opens.").font(.caption).foregroundStyle(.secondary)
            ForEach(away) { app in
                HStack {
                    Image(nsImage: Icons.of(app)).resizable().frame(width: 24, height: 24).accessibilityHidden(true)
                    Text(app.name)
                    Spacer()
                    Text(app.muted ? "Muted" : "\(Int((app.volume * 100).rounded()))%").foregroundStyle(.secondary)
                    Text(app.output?.name ?? "Default output").foregroundStyle(.secondary)
                    Button("Forget") { mixer.reset(app) }.controlSize(.small)
                }
            }
        }
        if !ignored.isEmpty {
            Divider()
            Text("Ignored").font(.headline)
            Text("Volumutt never touches or listens to these apps.").font(.caption).foregroundStyle(.secondary)
            ForEach(ignored) { app in
                HStack {
                    Image(nsImage: Icons.of(app)).resizable().frame(width: 24, height: 24).accessibilityHidden(true)
                    Text(app.name)
                    Spacer()
                    Button("Stop ignoring") { mixer.command("ignore", ["app": app.id, "on": false]) }.controlSize(.small)
                }
            }
        }
    }
}

struct OutputsPage: View {
    @ObservedObject var mixer: Mixer
    @State private var renaming: Output?
    @State private var name = ""
    @State private var eqOpen: Set<String> = []

    var body: some View {
        let view = mixer.view
        ForEach(view.outputs) { o in
            HStack(alignment: .top, spacing: 10) {
                Image(systemName: "hifispeaker.fill").frame(width: 24).foregroundStyle(.secondary)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 4) {
                    HStack {
                        Text(o.name).fontWeight(.medium)
                        if o.uid == view.defaultOutput {
                            Text("Default").font(.caption2).padding(.horizontal, 6).padding(.vertical, 2)
                                .background(.quaternary, in: Capsule())
                        }
                        if o.hidden == true { Text("Hidden").font(.caption).foregroundStyle(.secondary) }
                        Spacer()
                        Menu {
                            Button("Rename…") {
                                name = o.name
                                renaming = o
                            }
                            OutputSwitches(o: o, mixer: mixer)
                            Toggle("Show equaliser", isOn: Binding(
                                get: { eqOpen.contains(o.uid) },
                                set: { if $0 { eqOpen.insert(o.uid) } else { eqOpen.remove(o.uid) } }))
                            Button("Import headphone correction…") { mixer.importCorrection(o) }
                        } label: {
                            Image(systemName: "ellipsis.circle")
                        }
                        .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
                        .accessibilityLabel("More for \(o.name)")
                    }
                    if let s = o.systemName, s != o.name { Text(s).font(.caption).foregroundStyle(.secondary) }
                    if eqOpen.contains(o.uid) {
                        BandsView(bands: o.eq ?? Bands()) { mixer.setBands(output: o.uid, $0) }
                    }
                    OutputControls(o: o, mixer: mixer)
                    let apps = view.playing(on: o).map(\.name)
                    Text(apps.isEmpty ? "Nothing is playing here" : "Playing: " + apps.joined(separator: ", "))
                        .font(.caption).foregroundStyle(.secondary)
                }
            }
        }
        Text("Choose an output for each app under Apps. Names and hiding only change Volumutt, not macOS.")
            .font(.caption).foregroundStyle(.secondary)
            .alert("Rename \(renaming?.name ?? "")", isPresented: Binding(
                get: { renaming != nil }, set: { if !$0 { renaming = nil } })) {
                TextField("Name", text: $name)
                Button("Rename") { if let o = renaming { mixer.command("rename_output", ["uid": o.uid, "name": name]) } }
                Button("Use the name from macOS") {
                    if let o = renaming { mixer.command("rename_output", ["uid": o.uid, "name": ""]) }
                }
                Button("Cancel", role: .cancel) {}
            }
        Divider()
        OrderSetting(mixer: mixer)
    }
}

extension Mixer {
    /// `nil` takes the limit away.
    func limit(_ o: Output, _ to: Float?) {
        command("limit_output", to.map { ["uid": o.uid, "to": $0] } ?? ["uid": o.uid])
    }
}

/// The on-off options of an output, for its menu and for Settings.
struct OutputSwitches: View {
    let o: Output
    let mixer: Mixer

    var body: some View {
        if o.volume != nil {
            Toggle("Limit the volume", isOn: Binding(
                get: { o.max != nil }, set: { mixer.limit(o, $0 ? Swift.max(o.volume ?? 1, 0.1) : nil) }))
        } else {
            Toggle("Add a volume slider", isOn: Binding(
                get: { o.soft != nil }, set: { mixer.setSoft(o.uid, $0 ? 1 : nil) }))
        }
        Toggle("Hide from menus", isOn: Binding(
            get: { o.hidden == true }, set: { mixer.command("hide_output", ["uid": o.uid, "on": $0]) }))
    }
}

/// The sliders and the correction of an output, as far as they are turned on.
struct OutputControls: View {
    let o: Output
    let mixer: Mixer

    var body: some View {
        if o.volume == nil, let v = o.soft {
            HStack {
                Text("Volume").font(.caption)
                Slider(value: Binding(get: { v }, set: { mixer.setSoft(o.uid, $0) }), in: 0...1)
                    .controlSize(.small).frame(width: 180)
                    .accessibilityLabel("Volume of \(o.name)")
                Text("\(Int((v * 100).rounded()))%").font(.caption).monospacedDigit()
            }
            VolumeKeysToggle()
            Text("Works on apps, not on macOS alert sounds or ignored apps. An app can be loud for a moment when it first plays.")
                .font(.caption2).foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        if let c = o.correction {
            HStack {
                Toggle("Correction: \(c.name)", isOn: Binding(
                    get: { c.on }, set: { mixer.command("use_correction", ["uid": o.uid, "on": $0]) }))
                    .toggleStyle(.checkbox)
                Button("Remove") { mixer.command("remove_correction", ["uid": o.uid]) }
            }
            .font(.caption).controlSize(.small)
        }
        if let m = o.max {
            HStack {
                Text("Never above").font(.caption)
                Slider(value: Binding(get: { m }, set: { mixer.limit(o, $0) }), in: 0.05...1)
                    .controlSize(.small).frame(width: 180)
                    .accessibilityLabel("Highest volume of \(o.name)")
                Text("\(Int((m * 100).rounded()))%").font(.caption).monospacedDigit()
            }
        }
    }
}

/// Everything in the "…" menu of an app, in the open.
struct AppOptions: View {
    @ObservedObject var mixer: Mixer
    @State private var picked = ""

    var body: some View {
        let apps = mixer.view.apps.filter { $0.ignored != true }
        VStack(alignment: .leading, spacing: 8) {
            Text("Options for each app").font(.headline)
            if let app = apps.first(where: { $0.id == picked }) ?? apps.first {
                Picker("App", selection: Binding(get: { app.id }, set: { picked = $0 })) {
                    ForEach(apps) { Text($0.name).tag($0.id) }
                }
                .fixedSize()
                AppSwitch(.clean, app, mixer)
                Note("For calls. Keeps voices and takes away sounds such as fans and typing. Music almost disappears too. It changes what you hear, not what others hear from you.")
                AppSwitch(.even, app, mixer)
                Note("Turns loud parts down, for films and podcasts. It never makes anything louder.")
                AppSwitch(.boost, app, mixer)
                Note("For apps that are too quiet. A limiter holds back the loudest peaks.")
                AppSwitch(.pin, app, mixer)
                Note("Keeps the app at the top of the list, even while it is closed.")
                if mixer.view.airplay == true {
                    AirPlayButton(app: app, mixer: mixer).controlSize(.small)
                    Note("Plays this app on an AirPlay speaker, about a second later. Its sound then goes over your network. To stop, choose another output for the app. After you quit Volumutt, choose the speaker again.")
                }
                Text("Balance")
                BalanceSlider(app: app, mixer: mixer).frame(maxWidth: 300)
                BandsView(bands: app.eq ?? Bands()) { mixer.setBands(app: app.id, $0) }.id(app.id)
                HStack {
                    if app.running, app.recording == nil { Button("Record…") { mixer.record(app) } }
                    if app.recording != nil { Button("Stop recording") { mixer.stopRecording(app) } }
                    Button("Ignore this app") { mixer.command("ignore", ["app": app.id, "on": true]) }
                    Button("Back to normal") { mixer.command("reset_app", ["app": app.id]) }
                }
                .controlSize(.small)
                Note("An ignored app plays as if Volumutt weren't there. You can undo that under Apps.")
            } else {
                Note("Apps appear here when they make a sound.")
            }
        }
        .toggleStyle(.checkbox)
    }
}

/// Everything in the "…" menu of an output, in the open.
struct OutputOptions: View {
    @ObservedObject var mixer: Mixer
    @State private var picked = ""
    @State private var name = ""

    var body: some View {
        let outputs = mixer.view.outputs
        VStack(alignment: .leading, spacing: 8) {
            Text("Options for each output").font(.headline)
            if let o = outputs.first(where: { $0.uid == picked })
                ?? outputs.first(where: { $0.uid == mixer.view.defaultOutput }) ?? outputs.first {
                Picker("Output", selection: Binding(get: { o.uid }, set: { picked = $0 })) {
                    ForEach(outputs) { Text($0.name).tag($0.uid) }
                }
                .fixedSize()
                HStack {
                    TextField("New name", text: $name).frame(width: 220).onSubmit { rename(o) }
                    Button("Rename") { rename(o) }.disabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
                    if let s = o.systemName, s != o.name {
                        Button("Use the name from macOS") { mixer.command("rename_output", ["uid": o.uid, "name": ""]) }
                    }
                }
                .controlSize(.small)
                OutputSwitches(o: o, mixer: mixer)
                OutputControls(o: o, mixer: mixer)
                BandsView(bands: o.eq ?? Bands()) { mixer.setBands(output: o.uid, $0) }.id(o.uid)
                Button("Import headphone correction…") { mixer.importCorrection(o) }.controlSize(.small)
                Note("Names and hiding only change Volumutt, not macOS.")
            } else {
                Note("No output found.")
            }
        }
        .toggleStyle(.checkbox)
    }

    private func rename(_ o: Output) {
        let n = name.trimmingCharacters(in: .whitespaces)
        if !n.isEmpty, mixer.command("rename_output", ["uid": o.uid, "name": n]) { name = "" }
    }
}

/// A small explanation under a setting.
struct Note: View {
    let text: String
    init(_ text: String) { self.text = text }

    var body: some View {
        Text(text).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
    }
}

/// Where apps go while their own output is not connected.
struct OrderSetting: View {
    @ObservedObject var mixer: Mixer

    var body: some View {
        let order = mixer.view.order ?? []
        let rest = mixer.view.outputs.filter { o in o.hidden != true && !order.contains { $0.uid == o.uid } }
        VStack(alignment: .leading, spacing: 6) {
            Text("When an app's output is not connected").font(.headline)
            Text(order.isEmpty
                ? "The app moves to the default output and goes back when its own output returns. Add outputs to try others first."
                : "The app moves to the first connected output in this list, or else to the default. It goes back when its own output returns. Apps set to the default output are not affected.")
                .font(.caption).foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            ForEach(Array(order.enumerated()), id: \.element.uid) { i, o in
                HStack {
                    Text("\(i + 1).").monospacedDigit().foregroundStyle(.secondary)
                    Text(o.name)
                    if !mixer.view.outputs.contains(where: { $0.uid == o.uid }) {
                        Text("not connected").font(.caption).foregroundStyle(.secondary)
                    }
                    Spacer()
                    Button { move(i, -1) } label: { Image(systemName: "arrow.up") }
                        .disabled(i == 0).accessibilityLabel("Move \(o.name) up")
                    Button { move(i, 1) } label: { Image(systemName: "arrow.down") }
                        .disabled(i == order.count - 1).accessibilityLabel("Move \(o.name) down")
                    Button { send(order.map(\.uid).filter { $0 != o.uid }) } label: { Image(systemName: "minus") }
                        .accessibilityLabel("Remove \(o.name)")
                }
                .controlSize(.small)
            }
            if !rest.isEmpty {
                Menu("Add output") {
                    ForEach(rest) { o in Button(o.name) { send(order.map(\.uid) + [o.uid]) } }
                }
                .fixedSize().controlSize(.small)
            }
        }
    }

    private func move(_ i: Int, _ by: Int) {
        var uids = (mixer.view.order ?? []).map(\.uid)
        uids.swapAt(i, i + by)
        send(uids)
    }

    private func send(_ uids: [String]) { mixer.command("order", ["uids": uids]) }
}

struct ScenesPage: View {
    @ObservedObject var mixer: Mixer
    @State private var name = ""
    @State private var replacing: String?

    var body: some View {
        let scenes = mixer.view.scenes ?? []
        Text("A scene remembers the volume, mute and output of every app. Switching to one puts all other apps back to normal.")
            .font(.caption).foregroundStyle(.secondary)
            .fixedSize(horizontal: false, vertical: true)
        ForEach(scenes) { s in
            HStack {
                Text(s.name).fontWeight(.medium)
                if s.active { Image(systemName: "checkmark").accessibilityLabel("In use") }
                Spacer()
                Button("Use") { mixer.useScene(s.name) }.disabled(s.active)
                Button("Delete", role: .destructive) { mixer.command("delete_scene", ["name": s.name]) }
            }
            .controlSize(.small)
        }
        HStack {
            TextField("Name, for example Work", text: $name).frame(width: 220).onSubmit(save)
            Button("Save how it sounds now", action: save).disabled(trimmed.isEmpty)
        }
        .confirmationDialog("Replace the scene \(replacing ?? "")?", isPresented: Binding(
            get: { replacing != nil }, set: { if !$0 { replacing = nil } })) {
            Button("Replace", role: .destructive) { store(trimmed) }
        }
    }

    private var trimmed: String { name.trimmingCharacters(in: .whitespaces) }

    private func save() {
        guard !trimmed.isEmpty else { return }
        if (mixer.view.scenes ?? []).contains(where: { $0.name == trimmed }) { replacing = trimmed } else { store(trimmed) }
    }

    private func store(_ n: String) {
        mixer.command("save_scene", ["name": n])
        name = ""
    }
}

struct CheckupPage: View {
    @State private var found: [Finding] = []

    var body: some View {
        ForEach(Array(found.enumerated()), id: \.offset) { _, f in
            HStack(alignment: .top) {
                Image(systemName: f.ok ? "checkmark.circle.fill" : "exclamationmark.triangle.fill")
                    .foregroundStyle(f.ok ? Color.green : Color.orange)
                    .accessibilityLabel(f.ok ? "Fine" : "Needs a look")
                VStack(alignment: .leading, spacing: 4) {
                    Text(f.text).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                    if !f.ok, f.text.hasPrefix("Permission:") { SettingsButton(page: .audio) }
                }
            }
        }
        Button("Check again") { found = Mixer.examine() }
            .onAppear { found = Mixer.examine() }
    }
}

struct DuckSetting: View {
    @ObservedObject var mixer: Mixer

    var body: some View {
        let duck = mixer.view.duck ?? Duck()
        VStack(alignment: .leading, spacing: 4) {
            Toggle("Lower other apps during calls", isOn: Binding(
                get: { duck.on }, set: { send(Duck(on: $0, level: duck.level)) }))
                .toggleStyle(.checkbox)
            if duck.on {
                HStack {
                    Text("Down to")
                    Slider(value: Binding(get: { duck.level }, set: { send(Duck(on: true, level: $0)) }), in: 0...1)
                        .frame(width: 180).controlSize(.small)
                        .accessibilityLabel("Volume of other apps during calls")
                    Text("\(Int((duck.level * 100).rounded()))% of their volume").monospacedDigit().foregroundStyle(.secondary)
                }
                .padding(.leading, 20)
            }
            Text("A call is any app that uses the microphone and plays sound at the same time. Other apps go no lower than 20%. Other sound in the same app, such as another browser tab, stays as it is.")
                .font(.caption).foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private func send(_ d: Duck) { mixer.command("duck", ["on": d.on, "level": d.level]) }
}

struct SettingsPage: View {
    @ObservedObject var mixer: Mixer
    @State private var asking = false

    var body: some View {
        LoginToggle()
        DuckSetting(mixer: mixer)
        AutoPauseSetting()
        ShortcutSettings()
        Divider()
        AppOptions(mixer: mixer)
        Divider()
        OutputOptions(mixer: mixer)
        Divider()
        Button("Reset all apps…") { asking = true }
            .confirmationDialog("Put every app back to full volume on the default output?", isPresented: $asking) {
                Button("Reset all apps", role: .destructive) { mixer.command("reset_sound") }
            }
        Divider()
        SwiftUI.Link("Read the guide", destination: URL(string: "https://github.com/dibun75/volumutt/blob/main/docs/guide.md")!)
        Text("Volumutt \(Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "")")
        Text("Sound stays on this Mac, unless you choose an AirPlay speaker for an app. Volumutt has no accounts or analytics, and records only when you press Record.")
            .font(.caption).foregroundStyle(.secondary)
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

    func applicationDidFinishLaunching(_ notification: Notification) {
        Shortcuts.shared.start { Self.mixer.perform($0) }
        AutoPause.shared.start { Self.mixer.now() }
        VolumeKeys.shared.start { Self.mixer.key($0) }
    }

    func application(_ application: NSApplication, open urls: [URL]) {
        for l in urls.compactMap(Link.init) where !Self.mixer.follow(l) { NSSound.beep() }
    }

    func applicationWillTerminate(_ notification: Notification) {
        Self.mixer.stop()
    }
}

struct VolumuttApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate

    var body: some Scene {
        MenuBarExtra {
            Panel(mixer: AppDelegate.mixer)
        } label: {
            MenuBarIcon(mixer: AppDelegate.mixer)
        }
        .menuBarExtraStyle(.window)

        Window("Volumutt", id: "main") {
            MainWindow(mixer: AppDelegate.mixer)
                .background(WindowWatcher { AppDelegate.mixer.setVisible("window", $0) })
                // In the Dock only while the window is open.
                .onAppear { NSApp.setActivationPolicy(.regular) }
                .onDisappear { NSApp.setActivationPolicy(.accessory) }
        }
        .defaultSize(width: 720, height: 480)
        // AppDelegate handles links. Without this, macOS also closes and reopens the window for each link.
        .handlesExternalEvents(matching: [])
    }
}

/// `--snapshot STATE.json OUT.png [PAGE [HEIGHT]]` draws the panel, or a page of the window, from made-up state. No engine runs.
@MainActor
func snapshot(_ state: String, _ out: String, _ page: String?, _ height: Double) -> Bool {
    guard let json = FileManager.default.contents(atPath: state), let demo: MixerView = parse(json) else { return false }
    let mixer = Mixer(demo: demo)
    let root = page.flatMap(Page.init(rawValue:)).map { AnyView(MainWindow(mixer: mixer, page: $0).frame(width: 720, height: height)) }
        ?? AnyView(Panel(mixer: mixer))
    let host = NSHostingView(rootView: root.background(Color(nsColor: .windowBackgroundColor)))
    let window = NSWindow(contentRect: .zero, styleMask: .borderless, backing: .buffered, defer: false)
    window.contentView = host
    window.setContentSize(host.fittingSize)
    host.layoutSubtreeIfNeeded()
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.5))
    // Twice as sharp, as on a Retina screen.
    let (w, h) = (Int(host.bounds.width) * 2, Int(host.bounds.height) * 2)
    guard let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: w, pixelsHigh: h, bitsPerSample: 8, samplesPerPixel: 4,
                                     hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)
    else { return false }
    rep.size = host.bounds.size
    host.cacheDisplay(in: host.bounds, to: rep)
    return FileManager.default.createFile(atPath: out, contents: rep.representation(using: .png, properties: [:]))
}

@MainActor
func doctor() -> Bool {
    let found = Mixer.examine()
    for f in found { print(f.ok ? "ok  " : "LOOK", f.text) }
    return found.allSatisfy(\.ok)
}

@main
enum Main {
    @MainActor
    static func main() {
        let a = CommandLine.arguments
        if a.count >= 4, a[1] == "--snapshot" {
            _ = NSApplication.shared
            exit(snapshot(a[2], a[3], a.count > 4 ? a[4] : nil, a.count > 5 ? Double(a[5]) ?? 480 : 480) ? 0 : 1)
        }
        if a.count == 2, a[1] == "doctor" {
            exit(doctor() ? 0 : 1)
        }
        VolumuttApp.main()
    }
}
