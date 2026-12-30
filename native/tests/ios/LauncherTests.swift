import UIKit
import XCTest

final class LauncherTests: XCTestCase {
    @MainActor private lazy var app = XCUIApplication(bundleIdentifier: "com.garconcode.garcon")

    @MainActor
    func rotate(to orientation: UIDeviceOrientation, settling element: XCUIElement) {
        XCUIDevice.shared.orientation = orientation
        var previous = CGRect.zero
        for _ in 0..<20 {
            RunLoop.current.run(until: Date().addingTimeInterval(0.5))
            let bounds = app.frame
            let expectedAspect = orientation == .landscapeLeft
                ? bounds.width > bounds.height : bounds.height > bounds.width
            guard expectedAspect, element.exists else {
                previous = .zero
                continue
            }
            let frame = element.frame
            if !frame.isEmpty && frame == previous { return }
            previous = frame
        }
        XCTFail("Launcher did not settle after rotation to \(orientation)")
    }

    @MainActor
    func waitForEnabled(_ element: XCUIElement, timeout: TimeInterval) {
        let ready = XCTNSPredicateExpectation(predicate: NSPredicate(format: "exists == true && enabled == true"), object: element)
        XCTAssertEqual(XCTWaiter.wait(for: [ready], timeout: timeout), .completed)
    }

    @MainActor
    func enterURL(_ url: String, into field: XCUIElement, clearWith reset: XCUIElement, tapFirst: Bool) {
        let deadline = Date().addingTimeInterval(30)
        var attempt = 0
        while Date() < deadline {
            if attempt == 0 {
                if tapFirst { field.tap() }
            } else {
                app.staticTexts["Garcon"].firstMatch.tap()
                _ = app.keyboards.firstMatch.waitForNonExistence(timeout: 2)
                if (field.value as? String) == url { return }
                let current = field.value as? String
                let placeholder = field.placeholderValue
                if let current = current, !current.isEmpty, current != placeholder {
                    waitForEnabled(reset, timeout: 15)
                    reset.tap()
                }
                waitForEnabled(field, timeout: 15)
                field.tap()
            }
            field.typeText(url)
            let typed = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", url), object: field)
            if XCTWaiter.wait(for: [typed], timeout: 2) == .completed { return }
            attempt += 1
        }
        XCTAssertEqual(field.value as? String, url)
    }

    @MainActor
    func expectTimeout() {
        let failure = app.staticTexts["Connection not ready"]
        let timeoutDetail = app.staticTexts["The server did not respond in time."]
        let retry = app.buttons["Retry"]
        XCTAssertTrue(failure.waitForExistence(timeout: 25))
        XCTAssertTrue(timeoutDetail.waitForExistence(timeout: 5))
        waitForEnabled(retry, timeout: 25)
    }

    @MainActor
    func testLauncher() {
        continueAfterFailure = false
        app.launch()
        let input = app.textFields.firstMatch
        let nameInput = app.textFields.element(boundBy: 1)
        let addServer = app.buttons["Add Server"]
        let submit = app.buttons["Open server"]
        for field in [input, nameInput, submit] {
            waitForEnabled(field, timeout: 15)
            XCTAssertTrue(field.isHittable)
            XCTAssertTrue(app.frame.contains(field.frame))
        }
        enterURL(fixtureURL, into: input, clearWith: addServer, tapFirst: true)
        app.staticTexts["Garcon"].firstMatch.tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForNonExistence(timeout: 5))
        rotate(to: .landscapeLeft, settling: submit)
        for _ in 0..<5 {
            if submit.isHittable { break }
            let start = app.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.75))
            let end = app.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.25))
            start.press(forDuration: 0.05, thenDragTo: end)
            let hittable = XCTNSPredicateExpectation(predicate: NSPredicate(format: "hittable == true"), object: submit)
            _ = XCTWaiter.wait(for: [hittable], timeout: 1)
        }
        XCTAssertEqual(input.value as? String, fixtureURL)
        XCTAssertTrue(submit.isHittable)
        rotate(to: .portrait, settling: submit)
        waitForEnabled(submit, timeout: 15)
        submit.tap()
        let reload = app.buttons["Reload fixture"]
        waitForEnabled(reload, timeout: 15)
        reload.tap()
        let back = app.buttons["Return from reload"]
        waitForEnabled(back, timeout: 15)
        app.terminate()
        app.launch()
        let restoredFixture = app.buttons["Restored fixture"]
        waitForEnabled(restoredFixture, timeout: 20)
        restoredFixture.tap()
        if isIPad {
            waitForEnabled(submit, timeout: 15)
            let dismiss = app.buttons["Cancel"]
            waitForEnabled(dismiss, timeout: 15)
            dismiss.tap()
            XCTAssertTrue(dismiss.waitForNonExistence(timeout: 15))
            let close = app.buttons["Close window"]
            waitForEnabled(close, timeout: 15)
            let hittable = XCTNSPredicateExpectation(predicate: NSPredicate(format: "hittable == true"), object: close)
            XCTAssertEqual(XCTWaiter.wait(for: [hittable], timeout: 15), .completed)
            close.tap()
        }
        waitForEnabled(submit, timeout: 15)
        app.terminate()
        app.launch()
        waitForEnabled(input, timeout: 15)
        let restored = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", fixtureURL), object: input)
        XCTAssertEqual(XCTWaiter.wait(for: [restored], timeout: 15), .completed)
        waitForEnabled(addServer, timeout: 15)
        addServer.tap()
        waitForEnabled(input, timeout: 15)
        enterURL(stalledURL, into: input, clearWith: addServer, tapFirst: false)
        app.staticTexts["Garcon"].firstMatch.tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForNonExistence(timeout: 5))
        waitForEnabled(submit, timeout: 15)
        submit.tap()
        expectTimeout()
        app.buttons["Retry"].tap()
        XCTAssertTrue(app.staticTexts["Connecting"].waitForExistence(timeout: 5))
        expectTimeout()
        let cancel = app.buttons["Cancel"]
        waitForEnabled(cancel, timeout: 15)
        cancel.tap()
        waitForEnabled(submit, timeout: 15)
        app.terminate()
    }
}
