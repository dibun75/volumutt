// Run with scripts/check-app.sh

@main enum Tests {
    static func main() {
        LinkTests.run()
        PauseTests.run()
    }
}

enum PauseTests {
    static func run() {
        var p = PausePlan()
        precondition(p.update(inCall: false, playing: ["music"]) == [])
        precondition(p.update(inCall: true, playing: ["spotify", "music"]) == [.pause("music"), .pause("spotify")])
        // Only Music could be paused. Later in the call nothing more happens, even if the user starts a player.
        p.didPause("music")
        precondition(p.update(inCall: true, playing: ["spotify"]) == [])
        precondition(p.update(inCall: false, playing: []) == [.play("music")])
        precondition(p.update(inCall: false, playing: []) == [])
        // A call without music leaves music alone afterwards.
        precondition(p.update(inCall: true, playing: []) == [])
        precondition(p.update(inCall: false, playing: []) == [])
        print("pause: ok")
    }
}
