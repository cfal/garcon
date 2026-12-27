import XCTest

final class LauncherTests: XCTestCase {
    @MainActor
    func waitForEnabled(_ element: XCUIElement, timeout: TimeInterval) {
        let ready = XCTNSPredicateExpectation(predicate: NSPredicate(format: "exists == true && enabled == true"), object: element)
        XCTAssertEqual(XCTWaiter.wait(for: [ready], timeout: timeout), .completed)
    }

    @MainActor
    func testLauncher() {
        continueAfterFailure = false
        let app = XCUIApplication(bundleIdentifier: "com.garconcode.garcon")
        app.launch()
        let input = app.textFields.firstMatch
        let nameInput = app.textFields.element(boundBy: 1)
        let submit = app.buttons["Open server"]
        for field in [input, nameInput, submit] {
            waitForEnabled(field, timeout: 15)
            XCTAssertTrue(field.isHittable)
            XCTAssertTrue(app.frame.contains(field.frame))
        }
        input.tap()
        input.typeText(fixtureURL)
        app.staticTexts["Garcon"].firstMatch.tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForNonExistence(timeout: 5))
        XCUIDevice.shared.orientation = .landscapeLeft
        XCTAssertGreaterThan(app.frame.width, app.frame.height)
        if !submit.isHittable { app.swipeUp() }
        waitForEnabled(submit, timeout: 15)
        XCTAssertTrue(submit.isHittable)
        XCUIDevice.shared.orientation = .portrait
        submit.tap()
        let reload = app.buttons["Reload fixture"]
        waitForEnabled(reload, timeout: 15)
        reload.tap()
        let back = app.buttons["Return from reload"]
        waitForEnabled(back, timeout: 15)
        back.tap()
        waitForEnabled(submit, timeout: 15)
        app.terminate()
        app.launch()
        waitForEnabled(input, timeout: 15)
        let restored = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", fixtureURL), object: input)
        XCTAssertEqual(XCTWaiter.wait(for: [restored], timeout: 15), .completed)
        let addServer = app.buttons["Add Server"]
        waitForEnabled(addServer, timeout: 15)
        addServer.tap()
        waitForEnabled(input, timeout: 15)
        input.typeText(stalledURL)
        app.staticTexts["Garcon"].firstMatch.tap()
        waitForEnabled(submit, timeout: 15)
        submit.tap()
        let failure = app.staticTexts["Connection not ready"]
        let retry = app.buttons["Retry"]
        XCTAssertTrue(failure.waitForExistence(timeout: 25))
        waitForEnabled(retry, timeout: 25)
        retry.tap()
        XCTAssertTrue(app.staticTexts["Connecting"].waitForExistence(timeout: 5))
        XCTAssertTrue(failure.waitForExistence(timeout: 25))
        waitForEnabled(retry, timeout: 25)
        let cancel = app.buttons["Cancel"]
        waitForEnabled(cancel, timeout: 15)
        cancel.tap()
        waitForEnabled(submit, timeout: 15)
        app.terminate()
    }
}
