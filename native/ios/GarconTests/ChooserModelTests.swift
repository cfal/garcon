import UIKit
import XCTest
@testable import Garcon

final class ChooserModelTests: XCTestCase {
    func testServerPresentation() {
        let named = ChooserServer(url: "http://EXAMPLE.test/work", name: "Work")
        XCTAssertEqual(named.displayName, "Work")
        XCTAssertTrue(named.insecure)
        let unnamed = ChooserServer(url: "https://example.test/work/", name: "")
        XCTAssertEqual(unnamed.displayName, "example.test")
        XCTAssertFalse(unnamed.insecure)
    }

    func testRowsFollowStoreAndKeepActiveServer() throws {
        let first = ChooserServer(url: "https://first.test/", name: "First")
        let second = ChooserServer(url: "https://second.test/", name: "Second")
        let deployment = try Deployment.parse(second.url)
        let target = RestoredScene(deployment: deployment, url: deployment.url)
        var model = ChooserModel()
        model.openURL = first.url
        model.update(recents: [first.url, second.url], names: [first.url: first.name, second.url: second.name])
        XCTAssertEqual(model.servers, [first, second])
        XCTAssertEqual(model.openURL, first.url)
        model.status = .connecting(target)
        model.update(recents: [first.url], names: [first.url: first.name, second.url: second.name])
        XCTAssertEqual(model.servers, [second, first])
        XCTAssertTrue(model.canCancel)
        model.status = .failed(target, "Network")
        model.update(recents: [], names: [second.url: second.name])
        XCTAssertEqual(model.servers, [second])
        XCTAssertEqual(model.status(for: second), .failed(target, "Network"))
        XCTAssertEqual(model.status(for: first), .selection)
        XCTAssertFalse(model.canCancel)
        model.canDismiss = true
        XCTAssertTrue(model.canCancel)
        model.status = .selection
        model.update(recents: [], names: [:])
        XCTAssertTrue(model.servers.isEmpty)
    }

    func testSavedNameReplacesAttemptNameWhenServerReturnsToStore() throws {
        let url = "https://example.test/"
        let deployment = try Deployment.parse(url)
        var model = ChooserModel()
        model.status = .connecting(RestoredScene(deployment: deployment, url: deployment.url))
        model.update(recents: [url], names: [url: "Saved"])
        XCTAssertEqual(model.servers.first?.name, "Saved")
    }

    func testThemeColorsResolveOffTheMainThread() async {
        let traits = UITraitCollection(userInterfaceStyle: .dark)
        let resolved = await Task.detached {
            [ChooserTheme.background, ChooserTheme.accent, ChooserTheme.accentText].map { $0.resolvedColor(with: traits) }
        }.value
        XCTAssertEqual(resolved, [
            UIColor(red: 20 / 255, green: 23 / 255, blue: 25 / 255, alpha: 1),
            UIColor(red: 130 / 255, green: 216 / 255, blue: 176 / 255, alpha: 1),
            UIColor(red: 16 / 255, green: 39 / 255, blue: 30 / 255, alpha: 1)
        ])
    }
}
