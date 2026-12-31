struct NavigationPolicy: Sendable {
    enum Action: String, Sendable {
        case allow, deny, chooser, reload, ready, prompt
    }

    static let pointerRects = 64
    static let suppressMenuMs = 1000

    enum Destination: Sendable {
        case page(CanonicalURL)
        case chooser, reload, ready, denied

        init(_ text: String) {
            switch text {
            case "garcon-host://switch-server/": self = .chooser
            case "garcon-host://reload-server/": self = .reload
            case "garcon-host://page-ready/": self = .ready
            case "garcon-host://close-window/": self = .denied
            default: self = CanonicalURL.parse(text).map(Self.page) ?? .denied
            }
        }
    }

    static func decide(_ target: Destination, deployment: Deployment?, mainFrame: Bool = true,
                       method: String = "GET", redirect: Bool = false, gesture: Bool = true) -> Action {
        guard let deployment, !mainFrame || method == "GET" else { return .deny }
        if case .page(let url) = target {
            if deployment.allows(url) { return .allow }
            guard mainFrame, !redirect, gesture,
                  ExternalLinkPolicy.allows(url, from: deployment.url, deployment: deployment) else { return .deny }
            return .prompt
        }
        guard mainFrame, !redirect else { return .deny }
        switch target {
        case .chooser: return .chooser
        case .reload: return .reload
        case .ready: return .ready
        case .denied, .page: return .deny
        }
    }

    static func parseBackgroundColor(_ text: String) -> [UInt8]? {
        guard text.utf8.count == 7, text.first == "#", text.dropFirst().allSatisfy({ $0.isHexDigit }),
              let rgb = UInt32(text.dropFirst(), radix: 16) else { return nil }
        return [UInt8(rgb >> 16), UInt8(truncatingIfNeeded: rgb >> 8), UInt8(truncatingIfNeeded: rgb)]
    }
}
