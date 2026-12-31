import Foundation

struct PolicyError: LocalizedError, Equatable {
    let message: String
    var errorDescription: String? { message }

    init(_ message: String) { self.message = message }

    static let invalid = Self("Enter a valid HTTP or HTTPS server URL.")
    static let incomplete = Self("Enter a complete HTTP or HTTPS server URL.")
    static let scheme = Self("Use an HTTP or HTTPS server URL.")
    static let extras = Self("Use a server URL without credentials, query parameters, or a fragment.")
    static let mount = Self("Use an unescaped server mount path without repeated slashes.")
}

struct Deployment: Sendable {
    let url: CanonicalURL
    var origin: String { url.origin }
    var mount: String { url.path }

    private init(_ url: CanonicalURL) { self.url = url }

    static func parse(_ input: String) throws -> Self {
        let text = input.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.contains("\\"), !text.contains("%"),
              !text.unicodeScalars.contains(where: { $0.properties.generalCategory == .control }),
              !text.split(separator: "/").contains(where: { $0 == "." || $0 == ".." }) else {
            throw PolicyError.invalid
        }
        guard let colon = text.firstIndex(of: ":") else { throw PolicyError.incomplete }
        let scheme = text[..<colon].lowercased()
        guard scheme == "http" || scheme == "https" else { throw PolicyError.scheme }
        guard text[colon...].hasPrefix("://") else { throw PolicyError.incomplete }
        let rest = text[colon...].dropFirst(3)
        guard !rest.contains("?"), !rest.contains("#") else { throw PolicyError.extras }
        let authority = rest.prefix { $0 != "/" }
        guard authority.utf8.allSatisfy({ $0 < 128 }) else { throw PolicyError.invalid }
        let (host, port) = try CanonicalURL.authority(authority.lowercased(), scheme: scheme)
        var path = String(rest.dropFirst(authority.count))
        guard !path.contains("//"), path.utf8.allSatisfy({ (33...126).contains($0) }) else {
            throw PolicyError.mount
        }
        if !path.hasSuffix("/") { path += "/" }
        let origin = scheme + "://" + host.text + (port.map { ":" + String($0) } ?? "")
        guard let url = CanonicalURL.parse(origin + path) else { throw PolicyError.mount }
        return Self(url)
    }

    func allows(_ target: CanonicalURL) -> Bool {
        target.origin == origin && !target.path.contains("%") && !target.path.contains("//")
            && (target.path.hasPrefix(mount) || target.path == mount.dropLast())
    }
}
