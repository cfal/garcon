struct NavigationPolicy: Sendable {
    enum Action: String, Sendable {
        case allow, deny, chooser, reload, ready, prompt
    }

    static let pointerRects = 64
    static let suppressMenuMs = 1000

    private static let destinations = [
        "garcon-host://switch-server/": Action.chooser,
        "garcon-host://reload-server/": Action.reload,
        "garcon-host://page-ready/": Action.ready,
        "garcon-host://close-window/": Action.deny
    ]

    static func decide(_ text: String, deployment: Deployment?, mainFrame: Bool = true,
                       method: String = "GET", redirect: Bool = false, gesture: Bool = true) -> Action {
        guard let deployment, !mainFrame || method == "GET" else { return .deny }
        if let action = destinations[text] {
            guard mainFrame, !redirect else { return .deny }
            return action
        }
        guard let url = CanonicalURL.parse(text) else { return .deny }
        if deployment.allows(url) { return .allow }
        guard mainFrame, !redirect, gesture,
              ExternalLinkPolicy.allows(url, from: deployment.url, deployment: deployment) else { return .deny }
        return .prompt
    }

    static func parseBackgroundColor(_ text: String) -> [UInt8]? {
        guard text.utf8.count == 7, text.first == "#", text.dropFirst().allSatisfy({ $0.isHexDigit }),
              let rgb = UInt32(text.dropFirst(), radix: 16) else { return nil }
        return [UInt8(rgb >> 16), UInt8(truncatingIfNeeded: rgb >> 8), UInt8(truncatingIfNeeded: rgb)]
    }
}
