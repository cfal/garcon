import WebKit

enum BridgeMessage: Sendable {
    static let handlers = ["garconWindow", "garconKeyboard", "garconAppearance", "garconPointerPolicy"]

    case close
    case environment
    case steer(Bool)
    case background([UInt8])
    case pointer(PointerPolicy.Update)

    @MainActor
    static func parse(_ message: WKScriptMessage, deployment: Deployment) -> Self? {
        guard message.frameInfo.isMainFrame, let payload = message.body as? String,
              let raw = message.frameInfo.request.url?.absoluteString,
              let source = CanonicalURL.parse(raw), deployment.allows(source) else { return nil }
        switch (message.name, payload) {
        case ("garconWindow", "close"): return .close
        case ("garconKeyboard", "environment"): return .environment
        case ("garconKeyboard", "on"): return .steer(true)
        case ("garconKeyboard", "off"): return .steer(false)
        case ("garconAppearance", _):
            return NavigationPolicy.parseBackgroundColor(payload).map(Self.background)
        case ("garconPointerPolicy", _):
            let update = try? JSONDecoder().decode(PointerPolicy.Update.self, from: Data(payload.utf8))
            return update.map(Self.pointer)
        default: return nil
        }
    }
}

@MainActor
final class BridgeProxy: NSObject, WKScriptMessageHandler {
    weak var session: BrowserSession?

    func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
        session?.receive(message)
    }
}
