import UIKit
import XCTest

final class UpgradeTests: LauncherTestCase {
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
                hittable(text("Garcon"), "Garcon").tap()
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
        hittable(text("Garcon"), "Garcon").tap()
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
    private func legacyLoads(_ expected: XCUIElementQuery) -> Bool {
        let timedOut = app.staticTexts["The server did not respond in time."]
        return poll(patience) {
            if pollMatch(expected, fallback: .singleMatch) != nil { return true }
            if timedOut.exists { pollMatch(button("Retry"))?.tap() }
            return false
        }
    }

    @MainActor
    func testSeed() async {
        continueAfterFailure = false
        app.launch()
        let seedCount = await pageRequestCount()
        enterServer(fixtureURL, named: "Synthetic")
        await waitForPageRequest(after: seedCount)
        XCTAssertTrue(legacyLoads(button("Seed one")))
        expectPage("Seed one")
        if isIPad && hasScenes {
            hittable(button("Seed one"), "Seed one").tap()
            submit(fixtureURL, named: "Synthetic")
            XCTAssertTrue(legacyLoads(button("Seed two")))
            expectPage("Seed two")
        }
        backgroundAndTerminate()
    }

    @MainActor
    private func checkScreen(_ route: String) {
        let label = "Check screen \(route)"
        hittable(app.buttons.matching(NSPredicate(format: "label == %@", label)), label).tap()
        let result = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH %@", "Screen check")).firstMatch
        XCTAssertTrue(result.waitForExistence(timeout: 120))
        XCTAssertEqual(result.label, "Screen checked \(route)")
    }

    @MainActor
    private func expectLoadedPage(_ label: String, row rowName: String) {
        XCTAssertTrue(loads(button(label), row: rowName))
        expectPage(label)
    }

    @MainActor
    func testUpgraded() async {
        continueAfterFailure = false
        let beforeConnect = await pageRequestCount()
        app.launch()
        if !hasScenes {
            savedServer()
        }
        await waitForPageRequest(after: beforeConnect)
        let route = hasScenes && isIPad ? "two" : "one"
        let pageLabel = "Restored \(route)"
        expectLoadedPage(pageLabel, row: "Synthetic")
        checkScreen(route)
        hittable(button(pageLabel), pageLabel).tap()
        XCTAssertTrue(row("Synthetic").firstMatch.waitForExistence(timeout: patience))
        hittable(button("Cancel"), "Cancel").tap()
        expectPage(pageLabel)
        XCTAssertTrue(app.staticTexts["Screen checked \(route)"].exists)
        hittable(button(pageLabel), pageLabel).tap()
        addServer(writtenURL, named: "Swift saved")
        expectLoadedPage("Restored written", row: "Swift saved")
        backgroundAndTerminate()
    }

    @MainActor
    func testRollback() async {
        continueAfterFailure = false
        let beforeLaunch = await pageRequestCount()
        app.launch()
        await waitForPageRequest(after: beforeLaunch)
        let entries = app.buttons.matching(NSPredicate(format: "label == 'Open server' OR label BEGINSWITH 'Rollback '"))
        XCTAssertTrue(legacyLoads(entries))
        let entry = hittable(entries, "chooser or restored page")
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
