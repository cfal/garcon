import UIKit
import XCTest

final class UpgradeTests: LauncherTestCase {
    @MainActor
    private func staticText(_ label: String) -> XCUIElementQuery {
        app.staticTexts.matching(NSPredicate(format: "label == %@", label))
    }

    @MainActor
    private func submit(_ url: String, named name: String) {
        XCTAssertEqual(hittable(field("Server URL"), "URL field", timeout: 20).value as? String, url)
        XCTAssertEqual(hittable(field("Name (optional)"), "Name field", timeout: 20).value as? String, name)
        hittable(button("Open server"), "Open server", timeout: 20).tap()
    }

    @MainActor
    private func enterLegacyURL(_ url: String) {
        let query = field("Server URL")
        let deadline = Date().addingTimeInterval(30)
        var attempt = 0
        while Date() < deadline {
            if attempt > 0 {
                hittable(staticText("Garcon"), "Garcon", kind: .text, timeout: 15).tap()
                _ = app.keyboards.firstMatch.waitForNonExistence(timeout: 2)
                if (pollMatch(query, fallback: .singleMatch)?.value as? String) == url { return }
                hittable(button("Add Server"), "Add Server", timeout: 15).tap()
            }
            hittable(query, "URL field", timeout: 20).tap()
            hittable(query, "URL field", timeout: 15).typeText(url)
            let typedDeadline = Date().addingTimeInterval(2)
            while Date() < typedDeadline {
                if (pollMatch(query, fallback: .singleMatch)?.value as? String) == url { break }
                RunLoop.current.run(until: Date().addingTimeInterval(0.2))
            }
            if (pollMatch(query, fallback: .singleMatch)?.value as? String) == url { return }
            attempt += 1
        }
        XCTAssertEqual(pollMatch(query, fallback: .singleMatch)?.value as? String, url)
    }

    @MainActor
    private func enterServer(_ url: String, named name: String) {
        enterLegacyURL(url)
        hittable(field("Name (optional)"), "Name field", timeout: 20).tap()
        hittable(field("Name (optional)"), "Name field", timeout: 20).typeText(name)
        hittable(staticText("Garcon"), "Garcon", kind: .text, timeout: 20).tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForNonExistence(timeout: 5))
        submit(url, named: name)
    }

    @MainActor
    private func enterNativeServer(_ url: String, named name: String) {
        enterInitialURL(url)
        hittable(field("Name"), "Name field", timeout: 20).tap()
        hittable(field("Name"), "Name field", timeout: 20).typeText(name)
        hittable(button("Connect"), "Connect", timeout: 20).tap()
    }

    @MainActor
    private func savedServer() {
        hittable(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Synthetic'")), "Synthetic", timeout: 20).tap()
    }

    @MainActor
    private func backgroundAndTerminate() {
        XCUIDevice.shared.press(.home)
        XCTAssertTrue(app.wait(for: .runningBackground, timeout: 10) || app.state == .runningBackgroundSuspended)
        app.terminate()
    }

    @MainActor
    func testSeed() {
        continueAfterFailure = false
        app.launch()
        enterServer(fixtureURL, named: "Synthetic")
        expectPage("Seed one")
        if isIPad && hasScenes {
            hittable(button("Seed one"), "Seed one", timeout: 20).tap()
            submit(fixtureURL, named: "Synthetic")
            expectPage("Seed two")
        }
        backgroundAndTerminate()
    }

    @MainActor
    private func checkScreen(_ route: String) {
        let label = "Check screen \(route)"
        hittable(app.buttons.matching(NSPredicate(format: "label == %@", label)), label, timeout: 15).tap()
        XCTAssertTrue(app.staticTexts["Screen checked \(route)"].waitForExistence(timeout: 15))
    }

    @MainActor
    func testUpgraded() {
        continueAfterFailure = false
        app.launch()
        if !hasScenes {
            savedServer()
        }
        let route = hasScenes && isIPad ? "two" : "one"
        let pageLabel = "Restored \(route)"
        expectPage(pageLabel)
        checkScreen(route)
        hittable(button(pageLabel), pageLabel, timeout: 20).tap()
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Synthetic'")).firstMatch.waitForExistence(timeout: 20))
        hittable(button("Cancel"), "Cancel", timeout: 15).tap()
        expectPage(pageLabel)
        XCTAssertTrue(app.staticTexts["Screen checked \(route)"].exists)
        hittable(button(pageLabel), pageLabel, timeout: 20).tap()
        hittable(button("Add Server"), "Add Server", timeout: 20).tap()
        enterNativeServer(writtenURL, named: "Swift saved")
        expectPage("Restored written")
        backgroundAndTerminate()
    }

    @MainActor
    func testRollback() {
        continueAfterFailure = false
        app.launch()
        let entry = hittable(app.buttons.matching(NSPredicate(format: "label == 'Open server' OR label BEGINSWITH 'Rollback '")), "chooser or restored page", timeout: 20)
        if entry.label.hasPrefix("Rollback ") { entry.tap() }
        XCTAssertTrue(visibleEnabled(button("Open server"), timeout: 20))
        XCTAssertFalse(app.staticTexts["Saved server settings are invalid."].exists)
        hittable(button("Add Server"), "Add Server", timeout: 20).tap()
        XCTAssertNotEqual(hittable(field("Server URL"), "URL field", timeout: 20).value as? String, writtenURL)
        XCTAssertNotEqual(hittable(field("Name (optional)"), "Name field", timeout: 20).value as? String, "Swift saved")
        hittable(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Swift saved'")), "Swift saved", timeout: 20).tap()
        XCTAssertEqual(hittable(field("Server URL"), "URL field", timeout: 20).value as? String, writtenURL)
        XCTAssertEqual(hittable(field("Name (optional)"), "Name field", timeout: 20).value as? String, "Swift saved")
    }
}
