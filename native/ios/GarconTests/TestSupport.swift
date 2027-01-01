import UIKit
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
final class SceneFixture {
    let app: AppDelegate
    let controller: SceneController
    let chooser: ChooserState

    init(store: SelectionStore, id: String) throws {
        let app = AppDelegate()
        self.app = app
        app.loadStore { store }
        let window = try keyWindow()
        let controller = SceneController(app: app, id: id, sessionTimeout: .seconds(120))
        controller.view.frame = window.bounds
        window.addSubview(controller.view)
        self.controller = controller
        chooser = controller.chooser
    }

    func stop() {
        controller.disconnect()
        controller.view.removeFromSuperview()
    }
}

extension XCTestCase {
    func temporaryStoreFile() throws -> URL {
        let directory = try temporaryDirectory()
        addTeardownBlock { try? FileManager.default.removeItem(at: directory) }
        return directory.appendingPathComponent("servers.json")
    }

    @MainActor
    func sceneFixture(store: SelectionStore, id: String) throws -> SceneFixture {
        let fixture = try SceneFixture(store: store, id: id)
        addTeardownBlock { await MainActor.run { fixture.stop() } }
        return fixture
    }

    @MainActor
    func loopbackServer() async throws -> LoopbackServer {
        let server = try LoopbackServer()
        addTeardownBlock { await MainActor.run { server.stop() } }
        try await server.start()
        return server
    }
}

@MainActor
func eventually(_ label: String = "Fixture condition", iterations: Int = 1200,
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
