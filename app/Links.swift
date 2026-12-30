import Foundation

/// What a `volumutt://` link asks for. Any web page can hold such a link, so links can't boost an app, can't turn a
/// microphone back on, and can't change where anything plays.
enum Link: Equatable {
    /// 0 to 1
    case volume(app: String, to: Float)
    /// Without `on` it switches.
    case mute(app: String, on: Bool?)
    case scene(name: String)
    case muteMicrophones
    case open

    init?(_ url: URL) {
        guard url.scheme?.lowercased() == "volumutt",
              let parts = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return nil }
        func text(_ name: String) -> String? {
            parts.queryItems?.first { $0.name == name }?.value.flatMap { $0.isEmpty ? nil : $0 }
        }
        switch parts.host?.lowercased() {
        case "volume":
            guard let app = text("app"), let to = text("to").flatMap(Float.init), (0...100).contains(to) else { return nil }
            self = .volume(app: app, to: to / 100)
        case "mute":
            guard let app = text("app") else { return nil }
            switch text("on") {
            case nil: self = .mute(app: app, on: nil)
            case "yes", "true", "1": self = .mute(app: app, on: true)
            case "no", "false", "0": self = .mute(app: app, on: false)
            default: return nil
            }
        case "scene":
            guard let name = text("name") else { return nil }
            self = .scene(name: name)
        case "mute-microphones": self = .muteMicrophones
        case "open": self = .open
        default: return nil
        }
    }
}
