import UIKit
import XCTest

final class UpgradeTests: LauncherTestCase {
    @MainActor
    private func staticText(_ label: String) -> XCUIElementQuery {
        app.staticTexts.matching(NSPredicate(format: "label == %@", label))
    }

    @MainActor
    private func submit(_ url: String, named name: String) {
        XCTAssertEqual(hittable(field("Server URL"), "URL field").value as? String, url)
        XCTAssertEqual(hittable(field("Name (optional)"), "Name field").value as? String, name)
        hittable(button("Open server"), "Open server").tap()
    }

    @MainActor
    private func enterLegacyURL(_ url: String) {
        let query = field("Server URL")
        var attempt = 0
        let entered = poll(patience) {
            if attempt > 0 {
                hittable(staticText("Garcon"), "Garcon").tap()
                _ = app.keyboards.firstMatch.waitForNonExistence(timeout: 2)
                if (pollMatch(query, fallback: .singleMatch)?.value as? String) == url { return true }
                hittable(button("Add Server"), "Add Server").tap()
            }
            focus(query, "URL field").typeText(url)
            attempt += 1
            return poll(2) { (pollMatch(query, fallback: .singleMatch)?.value as? String) == url }
        }
        if !entered {
            let actual = pollMatch(query, fallback: .singleMatch)?.value as? String ?? "nil"
            XCTFail("Expected \(url), got \(actual)")
        }
    }

    @MainActor
    private func enterServer(_ url: String, named name: String) {
        enterLegacyURL(url)
        focus(field("Name (optional)"), "Name field").typeText(name)
        hittable(staticText("Garcon"), "Garcon").tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForNonExistence(timeout: patience))
        submit(url, named: name)
    }

    @MainActor
    private func savedServer() {
        hittable(row("Synthetic"), "Synthetic").tap()
    }

    @MainActor
    private func backgroundAndTerminate() {
        XCUIDevice.shared.press(.home)
        XCTAssertTrue(app.wait(for: .runningBackground, timeout: patience) || app.state == .runningBackgroundSuspended)
        app.terminate()
    }

    @MainActor
    func testSeed() {
        continueAfterFailure = false
        app.launch()
        enterServer(fixtureURL, named: "Synthetic")
        expectPage("Seed one")
        if isIPad && hasScenes {
            hittable(button("Seed one"), "Seed one").tap()
            submit(fixtureURL, named: "Synthetic")
            expectPage("Seed two")
        }
        backgroundAndTerminate()
    }

    @MainActor
    private func checkScreen(_ route: String) {
        let label = "Check screen \(route)"
        hittable(app.buttons.matching(NSPredicate(format: "label == %@", label)), label).tap()
        XCTAssertTrue(app.staticTexts["Screen checked \(route)"].waitForExistence(timeout: 120))
    }

    @MainActor
    private func expectRestoredPage(_ label: String) {
        let timedOut = app.staticTexts["The server did not respond in time."]
        _ = poll(patience, interval: 0.5) { timedOut.exists || pollMatch(button(label)) != nil }
        if timedOut.exists { savedServer() }
        expectPage(label)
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
        expectRestoredPage(pageLabel)
        checkScreen(route)
        hittable(button(pageLabel), pageLabel).tap()
        XCTAssertTrue(row("Synthetic").firstMatch.waitForExistence(timeout: patience))
        hittable(button("Cancel"), "Cancel").tap()
        expectPage(pageLabel)
        XCTAssertTrue(app.staticTexts["Screen checked \(route)"].exists)
        hittable(button(pageLabel), pageLabel).tap()
        addServer(writtenURL, named: "Swift saved")
        expectPage("Restored written")
        backgroundAndTerminate()
    }

    @MainActor
    func testRollback() {
        continueAfterFailure = false
        app.launch()
        let entry = hittable(app.buttons.matching(NSPredicate(format: "label == 'Open server' OR label BEGINSWITH 'Rollback '")), "chooser or restored page")
        if entry.label.hasPrefix("Rollback ") { entry.tap() }
        XCTAssertTrue(visibleEnabled(button("Open server")))
        XCTAssertFalse(app.staticTexts["Saved server settings are invalid."].exists)
        hittable(button("Add Server"), "Add Server").tap()
        XCTAssertNotEqual(hittable(field("Server URL"), "URL field").value as? String, writtenURL)
        XCTAssertNotEqual(hittable(field("Name (optional)"), "Name field").value as? String, "Swift saved")
        hittable(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Swift saved'")), "Swift saved").tap()
        XCTAssertEqual(hittable(field("Server URL"), "URL field").value as? String, writtenURL)
        XCTAssertEqual(hittable(field("Name (optional)"), "Name field").value as? String, "Swift saved")
    }
}
