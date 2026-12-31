import UIKit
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

    func testSubmittedPrefillSurvivesSiblingSelection() {
        var model = ChooserModel()
        let first = "https://first.test/"
        let second = "https://second.test/"
        model.update(lastURL: first, recents: [first], names: [first: "First"])
        model.markSubmitted()
        for status in [ChooserModel.Status.connecting, .failed("Unavailable"), .selection] {
            model.status = status
            model.update(lastURL: second, recents: [second, first], names: [second: "Second"])
            XCTAssertEqual(model.url, first)
            XCTAssertEqual(model.name, "First")
            XCTAssertEqual(model.recents, [second, first])
        }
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

    @MainActor
    func testLongRecentsKeepValidationAndEditingInView() async throws {
        let dir = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: dir) }
        let app = AppDelegate()
        app.loadStore { try SelectionStore(file: dir.appendingPathComponent("servers.json")) }
        let controller = try mountScene(app, id: "small", frame: CGRect(x: 0, y: 0, width: 320, height: 568))
        defer {
            controller.disconnect()
            controller.view.removeFromSuperview()
        }
        controller.connect(.restore)
        let chooser = try XCTUnwrap(controller.children.first as? ChooserViewController)
        let recents = (0..<15).map { "https://server\($0).test/" }
        chooser.model.update(lastURL: nil, recents: recents, names: [:])
        chooser.model.enterURL("invalid")
        controller.view.layoutIfNeeded()
        let scroll = try XCTUnwrap(chooser.view.subviews.compactMap { $0 as? UIScrollView }.first)
        let stack = try XCTUnwrap(scroll.subviews.compactMap { $0 as? UIStackView }.first)
        XCTAssertGreaterThan(scroll.bounds.height, 400)
        let bottom = scroll.contentSize.height - scroll.bounds.height
        XCTAssertGreaterThan(bottom, 0)
        scroll.contentOffset.y = bottom
        chooser.performAction?(.submit)
        XCTAssertEqual(chooser.model.error, PolicyError.incomplete.message)
        let error = try XCTUnwrap(stack.arrangedSubviews.compactMap { $0 as? UILabel }
            .first { $0.text == chooser.model.error })
        XCTAssertFalse(error.isHidden)
        let rect = error.convert(error.bounds, to: scroll)
        XCTAssertTrue(scroll.bounds.insetBy(dx: -1, dy: -1).contains(rect),
                      "bounds \(scroll.bounds), contentSize \(scroll.contentSize), rect \(rect)")
        scroll.contentOffset.y = bottom - 30
        let beforeEdit = scroll.contentOffset
        chooser.model.enterURL("https://corrected.test/")
        controller.view.layoutIfNeeded()
        XCTAssertNil(chooser.model.error)
        XCTAssertEqual(scroll.contentOffset, beforeEdit)
        XCTAssertGreaterThan(scroll.contentOffset.y, 0)
    }
}
