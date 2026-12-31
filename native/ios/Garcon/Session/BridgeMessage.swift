import WebKit

enum BridgeMessage {
    static let handlers = ["garconWindow", "garconKeyboard", "garconAppearance", "garconPointerPolicy"]
}

@MainActor
final class BridgeProxy: NSObject, WKScriptMessageHandler {
    weak var session: BrowserSession?

    func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
        session?.receive(message)
    }
}
