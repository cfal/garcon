import Foundation

enum MonotonicClock {
    private static let origin = ContinuousClock.now

    static func seconds() -> TimeInterval {
        let elapsed = origin.duration(to: .now).components
        return Double(elapsed.seconds) + Double(elapsed.attoseconds) / 1e18
    }
}

struct LaunchGate: Sendable {
    static let intervalMs = 1000
    private var last: Int64?
    private let clock: @Sendable () -> Int64

    init(clock: @escaping @Sendable () -> Int64 = { Int64(MonotonicClock.seconds() * 1000) }) {
        self.clock = clock
    }

    mutating func admit() -> Bool { admit(at: clock()) }

    mutating func admit(at now: Int64) -> Bool {
        if let last, now - last < Self.intervalMs { return false }
        last = now
        return true
    }
}
