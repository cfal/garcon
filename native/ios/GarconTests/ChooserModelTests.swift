import XCTest
@testable import Garcon

final class ChooserModelTests: XCTestCase {
    func testDraftAndNameLookup() {
        var model = ChooserModel()
        let url = "http://example.test/work/"
        model.update(lastURL: url, recents: [url], names: [url: "Work"])
        XCTAssertEqual(model.name, "Work")
        XCTAssertTrue(model.warnHTTP)
        XCTAssertTrue(model.canSubmit)
        model.enterURL("https://other.test")
        XCTAssertFalse(model.warnHTTP)
        XCTAssertEqual(model.name, "")
        model.enterURL("http://EXAMPLE.test/work")
        XCTAssertEqual(model.name, "Work")
        model.enterName("Draft")
        model.update(lastURL: nil, recents: [], names: [:])
        XCTAssertEqual(model.url, "http://EXAMPLE.test/work")
        XCTAssertEqual(model.name, "Draft")
        XCTAssertTrue(model.recents.isEmpty)
    }

    func testAttemptAndSettingsGates() {
        var model = ChooserModel()
        XCTAssertFalse(model.canCancel)
        model.enterURL("https://example.test/")
        for status in [ChooserModel.Status.connecting, .failed("Network")] {
            model.status = status
            XCTAssertFalse(model.canSubmit)
            XCTAssertTrue(model.canCancel)
        }
        model.status = .selection
        XCTAssertEqual(model.url, "https://example.test/")
        XCTAssertTrue(model.canSubmit)
        model.storageError = "Corrupt"
        XCTAssertFalse(model.canSubmit)
        model.canDismiss = true
        XCTAssertTrue(model.canCancel)
    }
}
