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

    func install(in controller: WKUserContentController, hardware: Bool) throws {
        let options: [String: Any] = [
            "platform": "ios",
            "canCloseWindow": UIApplication.shared.supportsMultipleScenes,
            "hardwareKeyboardConnected": hardware
        ]
        let data = try JSONSerialization.data(withJSONObject: options)
        let script = WKUserScript(source: source + "(" + String(decoding: data, as: UTF8.self) + ");",
                                  injectionTime: .atDocumentStart, forMainFrameOnly: true)
        controller.removeAllUserScripts()
        controller.addUserScript(script)
    }
}
