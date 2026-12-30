import AppIntents

/// Actions for the Shortcuts app, Siri and Spotlight. scripts/build-app.sh adds the list of them that macOS reads.

struct IntentProblem: Error, CustomLocalizedStringResourceConvertible {
    let text: String
    var localizedStringResource: LocalizedStringResource { "\(text)" }

    static func noApp(_ name: String) -> Self {
        .init(text: "Volumutt doesn't know an app called \(name). An app appears once it has made a sound.")
    }
}

struct SetVolumeIntent: AppIntent {
    static let title: LocalizedStringResource = "Set App Volume"
    static let description = IntentDescription("Sets the volume of one app in Volumutt.")

    @Parameter(title: "App", description: "Its name, for example Music") var app: String
    @Parameter(title: "Volume in percent", inclusiveRange: (0, 100)) var percent: Int

    static var parameterSummary: some ParameterSummary { Summary("Set \(\.$app) to \(\.$percent)%") }

    @MainActor func perform() async throws -> some IntentResult {
        guard AppDelegate.mixer.follow(.volume(app: app, to: Float(percent) / 100)) else { throw IntentProblem.noApp(app) }
        return .result()
    }
}

struct MuteIntent: AppIntent {
    static let title: LocalizedStringResource = "Mute App"
    static let description = IntentDescription("Mutes or unmutes one app in Volumutt.")

    @Parameter(title: "App", description: "Its name, for example Music") var app: String
    @Parameter(title: "Mute", default: true) var on: Bool

    static var parameterSummary: some ParameterSummary { Summary("Mute \(\.$app): \(\.$on)") }

    @MainActor func perform() async throws -> some IntentResult {
        guard AppDelegate.mixer.follow(.mute(app: app, on: on)) else { throw IntentProblem.noApp(app) }
        return .result()
    }
}

struct UseSceneIntent: AppIntent {
    static let title: LocalizedStringResource = "Use Scene"
    static let description = IntentDescription("Switches Volumutt to a saved scene.")

    @Parameter(title: "Scene", description: "The name of a saved scene") var name: String

    static var parameterSummary: some ParameterSummary { Summary("Use the scene \(\.$name)") }

    @MainActor func perform() async throws -> some IntentResult {
        guard AppDelegate.mixer.follow(.scene(name: name)) else {
            throw IntentProblem(text: "Volumutt has no scene called \(name).")
        }
        return .result()
    }
}

struct MuteMicrophonesIntent: AppIntent {
    static let title: LocalizedStringResource = "Mute Microphones"
    static let description = IntentDescription("Mutes every microphone on this Mac, or turns them back on.")

    @Parameter(title: "Mute", default: true) var on: Bool

    static var parameterSummary: some ParameterSummary { Summary("Mute all microphones: \(\.$on)") }

    @MainActor func perform() async throws -> some IntentResult {
        AppDelegate.mixer.command("mute_mic", ["on": on])
        return .result()
    }
}
