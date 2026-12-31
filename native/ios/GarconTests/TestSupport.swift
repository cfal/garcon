import UIKit
import WebKit
import XCTest
@testable import Garcon

@MainActor
func keyWindow() throws -> UIWindow {
    try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        .flatMap(\.windows).first(where: { $0.isKeyWindow }))
}

func temporaryDirectory() throws -> URL {
    let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    return directory
}

@MainActor
func mountScene(_ app: AppDelegate, id: String, frame: CGRect? = nil) throws -> SceneController {
    let window = try keyWindow()
    let controller = SceneController(app: app, id: id, sessionTimeout: .seconds(120))
    controller.view.frame = frame ?? window.bounds
    window.addSubview(controller.view)
    return controller
}

@MainActor
func eventually(_ label: String = "Fixture condition", iterations: Int = 500,
                file: StaticString = #filePath, line: UInt = #line, _ predicate: () -> Bool) async throws {
    for _ in 0..<iterations {
        if predicate() { return }
        try await Task.sleep(for: .milliseconds(50))
    }
    let message = "\(label) timed out at \(file):\(line)."
    XCTFail(message, file: file, line: line)
    throw PolicyError(message)
}

@MainActor
enum TestSupport {
    private static var webKitWarmed = false

    static func warmUpWebKit() async throws {
        guard !webKitWarmed else { return }
        let server = try LoopbackServer()
        defer { server.stop() }
        try await server.start()
        let fixture = try SessionFixture(server)
        defer { fixture.session.retire() }
        try await eventually("WebKit warmup", iterations: 2600) {
            fixture.failure != nil || (fixture.session.document == 1 && !fixture.session.webView.isLoading)
        }
        if let failure = fixture.failure { throw PolicyError(failure) }
        webKitWarmed = true
    }
}
