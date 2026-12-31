import UIKit
import WebKit

@MainActor
struct BridgeScript {
    private let source: String

    init() throws {
        guard let file = Bundle.main.url(forResource: "bridge", withExtension: "js") else {
            throw PolicyError("Unable to load the native bridge.")
        }
        source = try String(contentsOf: file, encoding: .utf8)
    }

    func install(in controller: WKUserContentController, hardware: Bool) {
        let options = "{\"platform\":\"ios\",\"canCloseWindow\":\(UIApplication.shared.supportsMultipleScenes),\"hardwareKeyboardConnected\":\(hardware)}"
        let script = WKUserScript(source: source + "(" + options + ");",
                                  injectionTime: .atDocumentStart, forMainFrameOnly: true)
        controller.removeAllUserScripts()
        controller.addUserScript(script)
    }
}
