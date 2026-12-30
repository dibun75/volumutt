// Run with scripts/check-app.sh
import Foundation

@main enum LinkTests {
    static func main() {
        func link(_ s: String) -> Link? { URL(string: s).flatMap(Link.init) }
        precondition(link("volumutt://volume?app=Music&to=40") == .volume(app: "Music", to: 0.4))
        precondition(link("volumutt://volume?app=Google%20Chrome&to=100") == .volume(app: "Google Chrome", to: 1))
        // Never above 100%, and no nonsense.
        for bad in ["volume?app=Music&to=101", "volume?app=Music&to=-1", "volume?app=Music&to=nan", "volume?to=5",
                    "volume?app=Music", "mute", "mute?app=Music&on=maybe", "scene", "scene?name=", "boost?app=Music", ""] {
            precondition(link("volumutt://" + bad) == nil, bad)
        }
        precondition(link("https://volume?app=Music&to=40") == nil)
        precondition(link("volumutt://mute?app=Music") == .mute(app: "Music", on: nil))
        precondition(link("volumutt://mute?app=Music&on=no") == .mute(app: "Music", on: false))
        precondition(link("volumutt://scene?name=Game%20night") == .scene(name: "Game night"))
        // A link can only mute microphones. It has no way to turn them on.
        precondition(link("volumutt://mute-microphones?on=no") == .muteMicrophones)
        print("links: ok")
    }
}
