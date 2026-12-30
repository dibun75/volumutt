/// Decides which players to pause when a call starts, and which to start again when it ends. `AutoPause` does it.
struct PausePlan {
    enum Step: Equatable { case pause(String), play(String) }

    private var inCall = false
    /// Players we paused, and so may start again.
    private(set) var paused: Set<String> = []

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
