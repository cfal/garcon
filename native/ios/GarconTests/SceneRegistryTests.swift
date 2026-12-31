import UIKit
import XCTest
@testable import Garcon

final class SceneRegistryTests: XCTestCase {
    @MainActor
    func testRolesAndOpener() async {
        let config = AppDelegate.configuration(for: .windowApplication)
        XCTAssertTrue(config.delegateClass === SceneDelegate.self)
        XCTAssertNil(AppDelegate.configuration(for: .windowExternalDisplayNonInteractive).delegateClass)
        let activity = NSUserActivity(activityType: LaunchIntent.openServer)
        activity.userInfo = ["originSceneId": "B"]
        XCTAssertEqual(LaunchIntent(activities: [activity]), .chooser(originSceneId: "B"))
        XCTAssertEqual(LaunchIntent(activities: []), .restore)
        XCTAssertEqual(SceneRegistry.focusID(preferred: "B", available: ["A", "B"]), "B")
        XCTAssertEqual(SceneRegistry.focusID(preferred: "C", available: ["A"]), "A")
        XCTAssertNil(SceneRegistry.focusID(preferred: nil, available: []))
    }

    @MainActor
    func testDiscardAndClosingRollback() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        let store = try SelectionStore(file: dir.appendingPathComponent("servers.json"))
        let app = AppDelegate()
        app.loadStore { store }
        let controller = SceneController(app: app, id: "a")
        controller.connect(.chooser(originSceneId: nil))
        defer { controller.disconnect() }
        controller.beginClose()
        XCTAssertTrue(controller.closing)
        controller.rollbackClose()
        XCTAssertFalse(controller.closing)
        let deployment = try Deployment.parse("https://example.test/")
        for id in ["a", "b"] {
            try store.saveScene(id, deployment: deployment, url: deployment.url, name: nil)
        }
        app.discard(["a"])
        XCTAssertNil(store.scene("a"))
        XCTAssertNotNil(store.scene("b"))
    }
}
