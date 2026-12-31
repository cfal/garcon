import Foundation

struct PointerPolicy: Sendable {
    enum Update: Sendable, Decodable {
        case rectangles([CGRect]?)
        case suppress(Int)

        private enum CodingKeys: CodingKey { case type, rects, durationMs }

        init(from decoder: Decoder) throws {
            let input = try decoder.container(keyedBy: CodingKeys.self)
            switch try input.decode(String.self, forKey: .type) {
            case "rects":
                if try input.decodeNil(forKey: .rects) {
                    self = .rectangles(nil)
                    return
                }
                let values = try input.decode([[Double]].self, forKey: .rects)
                var rectangles: [CGRect] = []
                for row in values {
                    guard row.count == 4, row.allSatisfy({ $0.isFinite }), row[2] > 0, row[3] > 0 else { continue }
                    rectangles.append(CGRect(x: row[0], y: row[1], width: row[2], height: row[3]))
                    if rectangles.count == NavigationPolicy.pointerRects { break }
                }
                self = .rectangles(rectangles)
            case "suppressMenu":
                let duration = try input.decode(Int.self, forKey: .durationMs)
                self = .suppress(min(NavigationPolicy.suppressMenuMs, max(1, duration)))
            default:
                throw PolicyError("Invalid pointer policy.")
            }
        }
    }

    private let clock: @Sendable () -> TimeInterval
    private var rectangles: [CGRect]?
    private var deadline: TimeInterval?

    init(clock: @escaping @Sendable () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }) {
        self.clock = clock
    }

    mutating func apply(_ update: Update) {
        switch update {
        case .rectangles(let rects): rectangles = rects
        case .suppress(let milliseconds): deadline = clock() + Double(milliseconds) / 1000
        }
    }

    func intercepts(_ point: CGPoint, in bounds: CGRect, zoom: CGFloat, minimumZoom: CGFloat) -> Bool {
        guard let rectangles, abs(zoom - minimumZoom) <= 0.01, bounds.contains(point) else { return false }
        return !rectangles.contains { $0.contains(point) }
    }

    mutating func clearSuppression() { deadline = nil }

    mutating func consumeSuppression() -> Bool {
        defer { clearSuppression() }
        return deadline.map { clock() <= $0 } ?? false
    }
}
