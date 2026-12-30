import AppKit
import Carbon.HIToolbox
import SwiftUI

/// What a system-wide shortcut can do.
enum Action: String, CaseIterable, Identifiable {
    case louder, quieter, mute, mic, panel
    var id: String { rawValue }

    var title: String {
        switch self {
        case .louder: "Front app louder"
        case .quieter: "Front app quieter"
        case .mute: "Mute front app"
        case .mic: "Mute microphones"
        case .panel: "Open the panel"
        }
    }

    var standard: Combo? {
        let mods = NSEvent.ModifierFlags([.control, .option]).rawValue
        return switch self {
        case .louder: Combo(key: UInt32(kVK_UpArrow), mods: mods, label: "↑")
        case .quieter: Combo(key: UInt32(kVK_DownArrow), mods: mods, label: "↓")
        case .mute: Combo(key: UInt32(kVK_ANSI_M), mods: mods, label: "M")
        case .mic: Combo(key: UInt32(kVK_ANSI_N), mods: mods, label: "N")
        case .panel: Combo(key: UInt32(kVK_ANSI_V), mods: mods, label: "V")
        }
    }
}

/// One key with its modifiers.
struct Combo: Codable, Equatable {
    var key: UInt32
    /// `NSEvent.ModifierFlags`
    var mods: UInt
    var label: String

    private var flags: NSEvent.ModifierFlags { .init(rawValue: mods) }

    var text: String {
        let signs: [(NSEvent.ModifierFlags, String)] = [(.control, "⌃"), (.option, "⌥"), (.shift, "⇧"), (.command, "⌘")]
        return signs.filter { flags.contains($0.0) }.map(\.1).joined() + label
    }

    var carbon: UInt32 {
        let map: [(NSEvent.ModifierFlags, Int)] =
            [(.control, controlKey), (.option, optionKey), (.shift, shiftKey), (.command, cmdKey)]
        return map.filter { flags.contains($0.0) }.reduce(0) { $0 | UInt32($1.1) }
    }

    /// `nil` unless the key comes with Control, Option or Command, so plain typing can't become a shortcut.
    init?(_ e: NSEvent) {
        let m = e.modifierFlags.intersection([.control, .option, .shift, .command])
        guard !m.isDisjoint(with: [.control, .option, .command]) else { return nil }
        let names: [Int: String] = [
            kVK_UpArrow: "↑", kVK_DownArrow: "↓", kVK_LeftArrow: "←", kVK_RightArrow: "→", kVK_Space: "Space",
            kVK_Return: "↩", kVK_Tab: "⇥", kVK_Delete: "⌫",
            kVK_F1: "F1", kVK_F2: "F2", kVK_F3: "F3", kVK_F4: "F4", kVK_F5: "F5", kVK_F6: "F6",
            kVK_F7: "F7", kVK_F8: "F8", kVK_F9: "F9", kVK_F10: "F10", kVK_F11: "F11", kVK_F12: "F12",
        ]
        let typed = e.charactersIgnoringModifiers?.uppercased() ?? ""
        guard let label = names[Int(e.keyCode)] ?? (typed.isEmpty ? nil : typed) else { return nil }
        self.init(key: UInt32(e.keyCode), mods: m.rawValue, label: label)
    }

    init(key: UInt32, mods: UInt, label: String) {
        (self.key, self.mods, self.label) = (key, mods, label)
    }
}

/// System-wide shortcuts. They need no permission. Off until the user turns them on.
@MainActor
final class Shortcuts: ObservableObject {
    static let shared = Shortcuts()

    @Published private(set) var on: Bool
    @Published private(set) var combos: [String: Combo]
    /// Shortcuts macOS refused, because another app has them.
    @Published private(set) var taken: Set<String> = []
    var run: (Action) -> Void = { _ in }

    private var keys: [EventHotKeyRef] = []
    private var handler: EventHandlerRef?
    private let store = UserDefaults.standard

    private init() {
        on = store.bool(forKey: "shortcutsOn")
        let saved = store.data(forKey: "shortcuts").flatMap { try? JSONDecoder().decode([String: Combo].self, from: $0) }
        combos = saved ?? Dictionary(uniqueKeysWithValues: Action.allCases.compactMap { a in a.standard.map { (a.rawValue, $0) } })
    }

    func start(_ run: @escaping (Action) -> Void) {
        self.run = run
        register()
    }

    func turn(_ on: Bool) {
        self.on = on
        store.set(on, forKey: "shortcutsOn")
        register()
    }

    /// `nil` removes the shortcut. A combination belongs to one action at a time.
    func set(_ a: Action, _ c: Combo?) {
        if let c { combos = combos.filter { $0.value.key != c.key || $0.value.mods != c.mods } }
        combos[a.rawValue] = c
        store.set(try? JSONEncoder().encode(combos), forKey: "shortcuts")
        register()
    }

    /// Lets go of all shortcuts, so the user can type one of them as a new choice.
    func pause() {
        keys.forEach { UnregisterEventHotKey($0) }
        keys = []
    }

    func register() {
        pause()
        taken = []
        guard on else { return }
        if handler == nil {
            var kind = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
            InstallEventHandler(GetApplicationEventTarget(), { _, event, _ in
                var id = EventHotKeyID()
                GetEventParameter(event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID), nil,
                                  MemoryLayout<EventHotKeyID>.size, nil, &id)
                let n = Int(id.id)
                MainActor.assumeIsolated {
                    if Action.allCases.indices.contains(n) { Shortcuts.shared.run(Action.allCases[n]) }
                }
                return noErr
            }, 1, &kind, nil, &handler)
        }
        for (i, a) in Action.allCases.enumerated() {
            guard let c = combos[a.rawValue] else { continue }
            var ref: EventHotKeyRef?
            let id = EventHotKeyID(signature: 0x564D5554, id: UInt32(i)) // "VMUT"
            if RegisterEventHotKey(c.key, c.carbon, id, GetApplicationEventTarget(), 0, &ref) == noErr, let ref {
                keys.append(ref)
            } else {
                taken.insert(a.rawValue)
            }
        }
    }
}

/// Click, then press the new keys. Escape cancels, Delete removes the shortcut.
struct ComboField: View {
    let action: Action
    @ObservedObject var shortcuts = Shortcuts.shared
    @State private var monitor: Any?

    var body: some View {
        Button(monitor != nil ? "Press keys…" : shortcuts.combos[action.rawValue]?.text ?? "None") {
            monitor == nil ? listen() : done()
        }
        .frame(minWidth: 90)
        .accessibilityLabel("Shortcut for \(action.title): \(shortcuts.combos[action.rawValue]?.text ?? "none")")
        .onDisappear { if monitor != nil { done() } }
    }

    private func listen() {
        shortcuts.pause()
        monitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { e in
            let plain = e.modifierFlags.intersection([.control, .option, .shift, .command]).isEmpty
            if plain, Int(e.keyCode) == kVK_Escape {
                done()
            } else if plain, Int(e.keyCode) == kVK_Delete {
                shortcuts.set(action, nil)
                done()
            } else if let c = Combo(e) {
                shortcuts.set(action, c)
                done()
            } else {
                NSSound.beep()
            }
            return nil
        }
    }

    private func done() {
        if let m = monitor { NSEvent.removeMonitor(m) }
        monitor = nil
        shortcuts.register()
    }
}

struct ShortcutSettings: View {
    @ObservedObject var shortcuts = Shortcuts.shared

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Toggle("Keyboard shortcuts in every app", isOn: Binding(get: { shortcuts.on }, set: { shortcuts.turn($0) }))
                .toggleStyle(.checkbox)
            if shortcuts.on {
                ForEach(Action.allCases) { a in
                    HStack {
                        Text(a.title).frame(width: 150, alignment: .leading)
                        ComboField(action: a)
                        if shortcuts.taken.contains(a.rawValue) {
                            Text("Used by another app").font(.caption).foregroundStyle(.orange)
                        }
                    }
                }
                .padding(.leading, 20)
                Text("Click a shortcut and press new keys. Delete removes it. You can also scroll over a volume slider.")
                    .font(.caption).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }
}

/// Turns scrolling over a view into small steps. Up or right is positive, 1 is the whole range.
struct ScrollSteps: ViewModifier {
    let step: (Float) -> Void
    @State private var monitor: Any?

    /// A wheel click counts as a line, a trackpad reports points.
    static func amount(_ e: NSEvent) -> Float {
        let up = (e.scrollingDeltaY - e.scrollingDeltaX) * (e.isDirectionInvertedFromDevice ? -1 : 1)
        return Float(up) * (e.hasPreciseScrollingDeltas ? 1.0 / 400 : 0.02)
    }

    func body(content: Content) -> some View {
        content
            .onHover { $0 ? watch() : stop() }
            .onDisappear { stop() }
    }

    private func watch() {
        guard monitor == nil else { return }
        monitor = NSEvent.addLocalMonitorForEvents(matching: .scrollWheel) { e in
            // Ignore the glide after the fingers have left the trackpad.
            if e.momentumPhase.isEmpty { step(Self.amount(e)) }
            return nil
        }
    }

    private func stop() {
        if let m = monitor { NSEvent.removeMonitor(m) }
        monitor = nil
    }
}
