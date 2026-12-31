import Foundation

enum MonotonicClock {
    private static let origin = ContinuousClock.now

    static func seconds() -> TimeInterval {
        let elapsed = origin.duration(to: .now).components
        return Double(elapsed.seconds) + Double(elapsed.attoseconds) / 1e18
    }
}
