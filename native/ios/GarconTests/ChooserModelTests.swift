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

    func testRowsFollowStoreAndKeepActiveServer() {
        let first = ChooserServer(url: "https://first.test/", name: "First")
        let second = ChooserServer(url: "https://second.test/", name: "Second")
        var model = ChooserModel()
        model.openURL = first.url
        model.update(recents: [first.url, second.url], names: [first.url: first.name, second.url: second.name])
        XCTAssertEqual(model.servers, [first, second])
        XCTAssertEqual(model.openURL, first.url)
        model.status = .connecting(second)
        model.update(recents: [first.url], names: [first.url: first.name])
        XCTAssertEqual(model.servers, [second, first])
        XCTAssertTrue(model.canCancel)
        model.status = .failed(second, "Network")
        model.update(recents: [], names: [:])
        XCTAssertEqual(model.servers, [second])
        XCTAssertFalse(model.canCancel)
        model.canDismiss = true
        XCTAssertTrue(model.canCancel)
        model.status = .selection
        model.update(recents: [], names: [:])
        XCTAssertTrue(model.servers.isEmpty)
    }

    func testSavedNameReplacesAttemptNameWhenServerReturnsToStore() {
        let url = "https://example.test/"
        var model = ChooserModel()
        model.status = .connecting(ChooserServer(url: url, name: "Attempt"))
        model.update(recents: [url], names: [url: "Saved"])
        XCTAssertEqual(model.servers.first?.name, "Saved")
    }
}
