import Foundation

struct CanonicalURL: Sendable, Equatable {
    enum Host: Sendable, Equatable {
        case dns(String)
        case ipv4([UInt8])
        case ipv6([UInt16])

        var text: String {
            switch self {
            case .dns(let name): return name
            case .ipv4(let bytes): return bytes.map(String.init).joined(separator: ".")
            case .ipv6(let words):
                var best = 0..<0
                var start = 0
                for i in words.indices {
                    if words[i] != 0 {
                        start = i + 1
                    } else if i + 1 - start > max(1, best.count) {
                        best = start..<(i + 1)
                    }
                }
                let parts = words.map { String($0, radix: 16) }
                if best.isEmpty { return "[" + parts.joined(separator: ":") + "]" }
                return "[" + parts[..<best.lowerBound].joined(separator: ":") + "::"
                    + parts[best.upperBound...].joined(separator: ":") + "]"
            }
        }
    }

    static let maxBytes = 8192
    let text: String
    let scheme: String
    let host: Host
    let port: UInt16?
    let path: String
    let query: String?
    let fragment: String?
    var hostText: String { host.text }
    var origin: String { Self.origin(scheme: scheme, host: host, port: port) }
    var hasUnescapedPath: Bool { !path.contains("%") && !path.contains("//") }

    static func origin(scheme: String, host: Host, port: UInt16?) -> String {
        scheme + "://" + host.text + (port.map { ":" + String($0) } ?? "")
    }

    private static func ipv4(_ raw: String) -> [UInt8]? {
        let parts = raw.components(separatedBy: ".")
        guard parts.count == 4 else { return nil }
        var result: [UInt8] = []
        for part in parts {
            guard let byte = UInt8(part), String(byte) == part else { return nil }
            result.append(byte)
        }
        return result
    }

    private static func ipv6(_ raw: String) -> [UInt16]? {
        var address = raw
        if address.contains(".") {
            guard let colon = address.lastIndex(of: ":"),
                  let bytes = ipv4(String(address[address.index(after: colon)...])) else { return nil }
            let high = UInt16(bytes[0]) << 8 | UInt16(bytes[1])
            let low = UInt16(bytes[2]) << 8 | UInt16(bytes[3])
            address = String(address[...colon]) + String(high, radix: 16) + ":" + String(low, radix: 16)
        }
        func words(_ part: String) -> [UInt16]? {
            if part.isEmpty { return [] }
            var result: [UInt16] = []
            for word in part.components(separatedBy: ":") {
                guard (1...4).contains(word.count), word.allSatisfy({ $0.isHexDigit }),
                      let value = UInt16(word, radix: 16) else { return nil }
                result.append(value)
            }
            return result
        }
        let halves = address.components(separatedBy: "::")
        guard halves.count <= 2, let left = words(halves[0]) else { return nil }
        if halves.count == 1 { return left.count == 8 ? left : nil }
        guard let right = words(halves[1]), left.count + right.count < 8 else { return nil }
        return left + Array(repeating: UInt16(0), count: 8 - left.count - right.count) + right
    }

    static func authority(_ raw: String, scheme: String) throws -> (Host, UInt16?) {
        guard !raw.contains("@") else { throw PolicyError.extras }
        let host: Host
        let suffix: Substring
        if raw.hasPrefix("[") {
            guard let end = raw.firstIndex(of: "]"),
                  let words = ipv6(String(raw[raw.index(after: raw.startIndex)..<end])) else {
                throw PolicyError.incomplete
            }
            host = .ipv6(words)
            suffix = raw[raw.index(after: end)...]
        } else {
            let name = String(raw.prefix { $0 != ":" })
            guard let last = name.split(separator: ".").last else { throw PolicyError.incomplete }
            guard name.utf8.allSatisfy({ (97...122).contains($0) || (48...57).contains($0) || [45, 46, 95].contains($0) }) else {
                throw PolicyError.invalid
            }
            if last.hasPrefix("0x") || last.allSatisfy({ $0.isNumber }) {
                guard let bytes = ipv4(name) else { throw PolicyError.invalid }
                host = .ipv4(bytes)
            } else {
                host = .dns(name)
            }
            suffix = raw.dropFirst(name.count)
        }
        if suffix.isEmpty { return (host, nil) }
        let digits = suffix.dropFirst()
        guard suffix.first == ":", (1...5).contains(digits.count), digits.first != "0",
              digits.allSatisfy({ $0.isNumber }), let port = UInt16(digits) else { throw PolicyError.incomplete }
        return (host, port == (scheme == "https" ? 443 : 80) ? nil : port)
    }

    static func parse(_ text: String) -> Self? {
        guard (1...maxBytes).contains(text.utf8.count),
              text.utf8.allSatisfy({ (33...126).contains($0) && ![34, 60, 62, 92].contains($0) }),
              let separator = text.range(of: "://") else { return nil }
        let scheme = String(text[..<separator.lowerBound])
        let rest = text[separator.upperBound...]
        guard scheme == "http" || scheme == "https",
              let slash = rest.firstIndex(where: { "/?#".contains($0) }), rest[slash] == "/",
              let (host, port) = try? authority(String(rest[..<slash]), scheme: scheme) else { return nil }
        let segments = rest[slash...].split(separator: "#", maxSplits: 1, omittingEmptySubsequences: false)
        if segments.count == 2, segments[1].contains("`") { return nil }
        let route = segments[0].split(separator: "?", maxSplits: 1, omittingEmptySubsequences: false)
        let path = String(route[0])
        let query = route.count == 2 ? String(route[1]) : nil
        guard query?.contains("'") != true, !path.contains(where: { "`{}^".contains($0) }),
              !path.split(separator: "/").contains(where: {
                  let part = $0.lowercased().replacingOccurrences(of: "%2e", with: ".")
                  return part == "." || part == ".."
              }) else { return nil }
        let parsed = Self(text: text, scheme: scheme, host: host, port: port, path: path,
                          query: query, fragment: segments.count == 2 ? String(segments[1]) : nil)
        return parsed.origin == text[..<slash] ? parsed : nil
    }
}
