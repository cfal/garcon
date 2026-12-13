import XCTest

final class LauncherTests: XCTestCase {
    @MainActor
    func testLauncher() {
        continueAfterFailure = false
        let app = XCUIApplication(bundleIdentifier: "com.garconcloud.garcon")
        app.launch()
        let input = app.textFields.firstMatch
        let submit = app.buttons["Open server"]
        XCTAssertTrue(submit.waitForExistence(timeout: 15))
        for field in [input, app.textFields.element(boundBy: 1), submit] {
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
        XCTAssertTrue(submit.isHittable)
        XCUIDevice.shared.orientation = .portrait
        submit.tap()
        let reload = app.buttons["Reload fixture"]
        XCTAssertTrue(reload.waitForExistence(timeout: 15))
        reload.tap()
        let back = app.buttons["Return from reload"]
        XCTAssertTrue(back.waitForExistence(timeout: 15))
        back.tap()
        XCTAssertTrue(submit.waitForExistence(timeout: 15))
        app.terminate()
        app.launch()
        XCTAssertTrue(input.waitForExistence(timeout: 15))
        XCTAssertEqual(input.value as? String, fixtureURL)
        app.buttons["Add Server"].tap()
        input.typeText(stalledURL)
        app.staticTexts["Garcon"].firstMatch.tap()
        submit.tap()
        let waiting = app.staticTexts["Waiting for fixture"]
        XCTAssertTrue(waiting.waitForExistence(timeout: 15))
        let retry = app.buttons["Retry"]
        XCTAssertTrue(retry.waitForExistence(timeout: 45))
        retry.tap()
        XCTAssertTrue(waiting.waitForExistence(timeout: 15))
        XCTAssertTrue(retry.waitForExistence(timeout: 45))
        app.buttons["Cancel"].tap()
        XCTAssertTrue(submit.waitForExistence(timeout: 15))
        app.terminate()
    }
}
