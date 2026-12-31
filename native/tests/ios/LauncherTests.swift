import UIKit
import XCTest

enum LookupKind {
    case enabled
    case text
}

enum PollFallback {
    case never
    case singleMatch
}

class LauncherTestCase: XCTestCase {
    @MainActor lazy var app = XCUIApplication(bundleIdentifier: "com.garconcode.garcon")

    @MainActor
    func button(_ label: String) -> XCUIElementQuery {
        app.buttons.matching(NSPredicate(format: "label == %@", label))
    }

    @MainActor
    func field(_ label: String) -> XCUIElementQuery {
        app.textFields.matching(NSPredicate(
            format: "label == %@ OR label BEGINSWITH %@ OR label ENDSWITH %@",
            label, label + ", ", ", " + label
        ))
    }

    @MainActor
    func pollMatch(_ query: XCUIElementQuery, kind: LookupKind = .enabled, fallback: PollFallback = .never) -> XCUIElement? {
        let all = query.allElementsBoundByIndex
        let candidates = kind == .enabled ? all.filter { $0.isEnabled } : all
        if let first = candidates.first(where: { $0.isHittable }) { return first }
        if fallback == .singleMatch, candidates.count == 1 { return candidates[0] }
        return nil
    }

    @MainActor
    func hittable(_ query: XCUIElementQuery, _ label: String, kind: LookupKind = .enabled, timeout: TimeInterval = 10) -> XCUIElement {
        let deadline = Date().addingTimeInterval(timeout)
        let fallbackAt = min(deadline, Date().addingTimeInterval(2))
        while true {
            let allowFallback = !isIPad && Date() >= fallbackAt
            if let found = pollMatch(query, kind: kind, fallback: allowFallback ? .singleMatch : .never) { return found }
            if Date() >= deadline {
                XCTFail("No usable \(label)")
                return query.firstMatch
            }
            RunLoop.current.run(until: Date().addingTimeInterval(0.2))
        }
    }

    @MainActor
    func focus(_ query: XCUIElementQuery, _ label: String) -> XCUIElement {
        let input = hittable(query, label, timeout: 20)
        let focused = NSPredicate(format: "hasKeyboardFocus == true")
        for _ in 0..<3 {
            input.coordinate(withNormalizedOffset: CGVector(dx: 0.95, dy: 0.5)).tap()
            let expectation = XCTNSPredicateExpectation(predicate: focused, object: input)
            if XCTWaiter.wait(for: [expectation], timeout: 10) == .completed { return input }
        }
        XCTFail("\(label) has no keyboard focus")
        return input
    }

    @MainActor
    func visibleEnabled(_ query: XCUIElementQuery, timeout: TimeInterval = 20) -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while true {
            if pollMatch(query, kind: .enabled, fallback: .never) != nil { return true }
            if Date() >= deadline { return false }
            RunLoop.current.run(until: Date().addingTimeInterval(0.2))
        }
    }

    @MainActor
    func expectPage(_ label: String) {
        let page = button(label)
        let chooserControls = ["Open server", "Add Server", "Connect", "Cancel"].map(button)
        let deadline = Date().addingTimeInterval(20)
        while Date() < deadline {
            if page.allElementsBoundByIndex.contains(where: { $0.isHittable })
                && chooserControls.allSatisfy({ !$0.allElementsBoundByIndex.contains(where: { $0.isHittable }) }) { return }
            RunLoop.current.run(until: Date().addingTimeInterval(0.5))
        }
        XCTAssertTrue(page.allElementsBoundByIndex.contains(where: { $0.isHittable }))
        for control in chooserControls {
            XCTAssertFalse(control.allElementsBoundByIndex.contains(where: { $0.isHittable }))
        }
    }

    @MainActor
    func expectFieldValue(_ value: String, timeout: TimeInterval = 15) {
        let query = field("Server URL")
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if (pollMatch(query, fallback: .singleMatch)?.value as? String) == value { return }
            RunLoop.current.run(until: Date().addingTimeInterval(0.2))
        }
        XCTAssertEqual(pollMatch(query, fallback: .singleMatch)?.value as? String, value)
    }

    @MainActor
    func enterInitialURL(_ url: String) {
        let query = field("Server URL")
        let deadline = Date().addingTimeInterval(30)
        while Date() < deadline {
            let input = focus(query, "URL field")
            let current = input.value as? String ?? ""
            if !current.isEmpty && current != "https://garcon.example.com/" {
                input.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: current.count))
            }
            input.typeText(url)
            let typedDeadline = Date().addingTimeInterval(2)
            while Date() < typedDeadline {
                if (pollMatch(query, fallback: .singleMatch)?.value as? String) == url { break }
                RunLoop.current.run(until: Date().addingTimeInterval(0.2))
            }
            if (pollMatch(query, fallback: .singleMatch)?.value as? String) == url { return }
        }
        XCTAssertEqual(pollMatch(query, fallback: .singleMatch)?.value as? String, url)
    }
}

final class LauncherTests: LauncherTestCase {
    @MainActor
    func rotate(to orientation: UIDeviceOrientation, settling label: String) {
        XCUIDevice.shared.orientation = orientation
        let query = button(label)
        var previous = CGRect.zero
        for _ in 0..<20 {
            RunLoop.current.run(until: Date().addingTimeInterval(0.5))
            guard let element = query.allElementsBoundByIndex.first(where: { $0.isHittable }) else {
                previous = .zero
                continue
            }
            let frame = element.frame
            let center = CGPoint(x: frame.midX, y: frame.midY)
            guard let window = app.windows.allElementsBoundByIndex.first(where: { $0.frame.contains(center) }) else {
                previous = .zero
                continue
            }
            let bounds = window.frame
            let expectedAspect = orientation == .landscapeLeft
                ? bounds.width > bounds.height : bounds.height > bounds.width
            if expectedAspect && !frame.isEmpty && frame == previous { return }
            previous = frame
        }
        XCTFail("Launcher did not settle after rotation to \(orientation)")
    }

    @MainActor
    private func row(_ name: String) -> XCUIElementQuery {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", name))
    }

    @MainActor
    private func addServer(_ url: String, named name: String) {
        hittable(button("Add Server"), "Add Server", timeout: 15).tap()
        enterInitialURL(url)
        focus(field("Name"), "Name field").typeText(name)
        hittable(button("Connect"), "Connect", timeout: 15).tap()
    }

    @MainActor
    private func swipe(_ row: XCUIElement, action: String) {
        for _ in 0..<2 {
            let start = row.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.5))
            let end = row.coordinate(withNormalizedOffset: CGVector(dx: 0.4, dy: 0.5))
            start.press(forDuration: 0.05, thenDragTo: end)
            if visibleEnabled(button(action), timeout: 2) {
                hittable(button(action), action, timeout: 5).tap()
                return
            }
        }
        XCTFail("No \(action) action after swipe")
    }

    @MainActor
    func expectTimeout() {
        XCTAssertTrue(app.staticTexts["The server did not respond in time."].waitForExistence(timeout: 25))
        XCTAssertTrue(visibleEnabled(row("Stalled"), timeout: 5))
    }

    @MainActor
    func testLauncher() {
        continueAfterFailure = false
        app.launch()
        XCTAssertTrue(visibleEnabled(field("Server URL"), timeout: 15))
        let connect = button("Connect").firstMatch
        XCTAssertTrue(connect.waitForExistence(timeout: 15))
        XCTAssertFalse(connect.isEnabled)
        XCTAssertFalse(field("Name").firstMatch.exists)
        XCTAssertTrue(app.frame.contains(field("Server URL").firstMatch.frame))
        XCTAssertTrue(app.frame.contains(connect.frame))
        enterInitialURL("invalid")
        hittable(button("Connect"), "Connect", timeout: 15).tap()
        XCTAssertTrue(app.staticTexts["Enter a complete HTTP or HTTPS server URL."].waitForExistence(timeout: 5))
        enterInitialURL(fixtureURL)
        XCTAssertTrue(connect.isEnabled)
        hittable(button("Connect"), "Connect", timeout: 15).tap()
        hittable(button("Reload fixture"), "Reload fixture", timeout: 15).tap()
        XCTAssertTrue(visibleEnabled(button("Return from reload"), timeout: 15))
        app.terminate()
        app.launch()
        hittable(app.links.matching(NSPredicate(format: "label == %@", "External guide")), "External guide", timeout: 20).tap()
        let prompt = app.alerts["Open external link?"]
        XCTAssertTrue(prompt.waitForExistence(timeout: 5))
        prompt.buttons["Cancel"].tap()
        XCTAssertTrue(visibleEnabled(button("Restored fixture"), timeout: 15))
        let file = app.webViews.buttons.matching(NSPredicate(format: "label CONTAINS[c] 'file'"))
        hittable(file, "file input", timeout: 15).tap()
        let choose = app.descendants(matching: .any).matching(NSPredicate(format: "label IN {'Choose File', 'Choose Files'}")).firstMatch
        if choose.waitForExistence(timeout: 3) { choose.tap() }
        let picker = app.descendants(matching: .any).matching(NSPredicate(format: "label IN {'Recents', 'Browse', 'On My iPhone', 'On My iPad', 'iCloud Drive'}")).firstMatch
        XCTAssertTrue(picker.waitForExistence(timeout: 10))
        hittable(app.buttons.matching(NSPredicate(format: "label == 'Cancel' OR identifier == 'Cancel'")), "picker Cancel", timeout: 10).tap()
        hittable(button("Restored fixture"), "Restored fixture", timeout: 15).tap()
        XCTAssertTrue(visibleEnabled(button("Add Server"), timeout: 15))
        let current = hittable(row("127.0.0.1"), "Current server", timeout: 15)
        swipe(current, action: "Edit")
        expectFieldValue(fixtureURL)
        focus(field("Name"), "Name field").typeText("Synthetic")
        hittable(button("Save"), "Save server", timeout: 15).tap()
        XCTAssertTrue(row("Synthetic").firstMatch.waitForExistence(timeout: 15))
        XCTAssertTrue(visibleEnabled(button("Add Server"), timeout: 15))
        addServer(failureURL, named: "Failure")
        XCTAssertTrue(app.staticTexts["The server returned HTTP 502."].waitForExistence(timeout: 15))
        let failure = hittable(row("Failure"), "Failure", timeout: 15)
        failure.tap()
        XCTAssertTrue(app.staticTexts["The server returned HTTP 503."].waitForExistence(timeout: 15))
        addServer(stalledURL, named: "Stalled")
        XCTAssertTrue(app.staticTexts["Connecting"].waitForExistence(timeout: 5))
        expectTimeout()
        let stalled = hittable(row("Stalled"), "Stalled", timeout: 15)
        stalled.tap()
        XCTAssertTrue(app.staticTexts["Connecting"].waitForExistence(timeout: 5))
        expectTimeout()
        stalled.tap()
        XCTAssertTrue(app.staticTexts["Connecting"].waitForExistence(timeout: 5))
        hittable(button("Cancel"), "Cancel connecting", timeout: 15).tap()
        XCTAssertTrue(visibleEnabled(button("Add Server"), timeout: 15))
        XCTAssertFalse(app.staticTexts["Connecting"].exists)
        swipe(stalled, action: "Remove")
        XCTAssertTrue(row("Stalled").firstMatch.waitForNonExistence(timeout: 5))
        hittable(button("Cancel"), "Cancel chooser", timeout: 15).tap()
        expectPage("Restored fixture")
        if isIPad {
            hittable(button("Close window"), "Close window", timeout: 15).tap()
        } else {
            hittable(button("Restored fixture"), "Restored fixture", timeout: 10).tap()
        }
        XCTAssertTrue(visibleEnabled(button("Add Server"), timeout: 15))
        app.terminate()
        app.launch()
        XCTAssertTrue(visibleEnabled(button("Add Server"), timeout: 15))
        XCTAssertTrue(row("Synthetic").firstMatch.waitForExistence(timeout: 5))
        rotate(to: .landscapeLeft, settling: "Add Server")
        XCTAssertTrue(visibleEnabled(button("Add Server"), timeout: 15))
        rotate(to: .portrait, settling: "Add Server")
        hittable(row("Synthetic"), "Synthetic", timeout: 15).tap()
        expectPage("Restored fixture")
        app.terminate()
    }
}
