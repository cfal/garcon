import UIKit
import XCTest

let patience: TimeInterval = 60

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
    func poll(_ timeout: TimeInterval, interval: TimeInterval = 0.2, until condition: () -> Bool) -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while true {
            if condition() { return true }
            if Date() >= deadline { return false }
            RunLoop.current.run(until: Date().addingTimeInterval(interval))
        }
    }

    @MainActor
    func pollMatch(_ query: XCUIElementQuery, fallback: PollFallback = .never) -> XCUIElement? {
        let candidates = query.allElementsBoundByIndex.filter { $0.isEnabled }
        if let first = candidates.first(where: { $0.isHittable }) { return first }
        if fallback == .singleMatch, candidates.count == 1 { return candidates[0] }
        return nil
    }

    @MainActor
    func hittable(_ query: XCUIElementQuery, _ label: String) -> XCUIElement {
        let started = Date()
        var found: XCUIElement?
        _ = poll(patience) {
            let allowFallback = !isIPad && Date().timeIntervalSince(started) >= 2
            found = pollMatch(query, fallback: allowFallback ? .singleMatch : .never)
            return found != nil
        }
        if let found { return found }
        XCTFail("No usable \(label)")
        return query.firstMatch
    }

    @MainActor
    func focus(_ query: XCUIElementQuery, _ label: String) -> XCUIElement {
        let input = hittable(query, label)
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
    func visibleEnabled(_ query: XCUIElementQuery, timeout: TimeInterval = patience) -> Bool {
        poll(timeout) { pollMatch(query) != nil }
    }

    @MainActor
    private func requestCount(_ query: String = "") -> Int? {
        guard let url = URL(string: requestsURL + query), let text = try? String(contentsOf: url, encoding: .utf8) else { return nil }
        return Int(text)
    }

    @MainActor
    private func report(_ step: String) {
        XCTAssertNotNil(requestCount("?step=" + step), "The test server does not answer")
    }

    @MainActor
    private func pageRequests(above count: Int) -> Int? {
        var requests: Int?
        _ = poll(patience) {
            guard let current = requestCount(), current > count else { return false }
            requests = current
            return true
        }
        return requests
    }

    @MainActor
    func startPage(_ start: () -> Void) {
        let before = pageRequests(above: -1)
        XCTAssertNotNil(before, "The test server does not answer")
        start()
        let started = Date()
        let requested = pageRequests(above: before ?? 0) != nil
        let seconds = Int(Date().timeIntervalSince(started))
        print(requested ? "Page requested after \(seconds) s" : "::warning::No page request within \(seconds) s")
    }

    @MainActor
    func loads(_ expected: XCUIElementQuery, retry: () -> XCUIElement?) -> Bool {
        let shown = poll(patience) {
            if pollMatch(expected, fallback: .singleMatch) != nil { return true }
            if let control = retry() {
                report("retry")
                control.tap()
            }
            return false
        }
        if shown { report("shown") }
        return shown
    }

    @MainActor
    func loads(_ expected: XCUIElementQuery, row rowName: String) -> Bool {
        let failedRow = row(rowName).matching(NSPredicate(format: "label CONTAINS %@", "The server did not respond in time."))
        return loads(expected) { pollMatch(failedRow) }
    }

    @MainActor
    func text(_ label: String) -> XCUIElementQuery {
        app.staticTexts.matching(NSPredicate(format: "label == %@", label))
    }

    @MainActor
    func expectPage(_ label: String) {
        let page = button(label)
        let chooserControls = ["Open server", "Add Server", "Connect", "Cancel"].map(button)
        XCTAssertTrue(poll(patience, interval: 0.5) {
            page.allElementsBoundByIndex.contains(where: { $0.isHittable })
                && chooserControls.allSatisfy({ !$0.allElementsBoundByIndex.contains(where: { $0.isHittable }) })
        })
    }

    @MainActor
    func expectFieldValue(_ value: String) {
        let query = field("Server URL")
        let found = poll(patience) { (pollMatch(query, fallback: .singleMatch)?.value as? String) == value }
        if !found {
            let actual = pollMatch(query, fallback: .singleMatch)?.value as? String ?? "nil"
            XCTFail("Expected \(value), got \(actual)")
        }
    }

    @MainActor
    func enterInitialURL(_ url: String) {
        let query = field("Server URL")
        let entered = poll(patience) {
            let input = focus(query, "URL field")
            let current = input.value as? String ?? ""
            if !current.isEmpty && current != "https://garcon.example.com/" {
                input.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: current.count))
            }
            input.typeText(url)
            return poll(2) { (pollMatch(query, fallback: .singleMatch)?.value as? String) == url }
        }
        if !entered {
            let actual = pollMatch(query, fallback: .singleMatch)?.value as? String ?? "nil"
            XCTFail("Expected \(url), got \(actual)")
        }
    }

    @MainActor
    func row(_ name: String) -> XCUIElementQuery {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", name))
    }

    @MainActor
    func addServer(_ url: String, named name: String) {
        hittable(button("Add Server"), "Add Server").tap()
        enterInitialURL(url)
        focus(field("Name"), "Name field").typeText(name)
        hittable(button("Connect"), "Connect").tap()
    }

    @MainActor
    func shows(_ label: String) -> Bool {
        button(label).firstMatch.exists
    }

    @MainActor
    func pageLabels() -> [String] {
        app.webViews.buttons.allElementsBoundByIndex.map(\.label)
    }

    @MainActor
    func showsEventually(
        _ label: String, problem: String, file: StaticString = #filePath, line: UInt = #line
    ) {
        if poll(patience, until: { shows(label) }) { return }
        XCTFail("\(problem); the page shows \(pageLabels())", file: file, line: line)
    }

    @MainActor
    func hasValue(_ input: XCUIElement, _ text: String) -> Bool {
        (input.value as? String ?? "") == text
    }

    @MainActor
    func typeControl(_ key: String, whilePageShows label: String) {
        for _ in 0..<3 {
            app.typeKey(key, modifierFlags: .control)
            if poll(20, until: { !shows(label) }) { return }
            print("::warning::\(isIPad ? "iPad" : "iPhone") lost a Control key press, the page shows \(pageLabels())")
        }
    }

    @MainActor
    func checkHardwarePasteShortcut() {
        let copied = "fixture clipboard text"
        hittable(button("Copy fixture text"), "Copy fixture text").tap()
        showsEventually("Clipboard copied", problem: "The page could not copy the fixture text")

        let input = focus(field("Paste field"), "paste field")
        typeControl("v", whilePageShows: "Paste idle")
        showsEventually("Pasted 1", problem: "Ctrl+V did not paste the copied text")
        XCTAssertTrue(poll(10, until: { hasValue(input, copied) }), "The pasted text is not in the field")
        showsEventually("Paste checked", problem: "The app did not answer the page after the extra paste requests")
        XCTAssertTrue(hasValue(input, copied) && shows("Pasted 1"),
                      "A paste request without a new press pasted again")

        hittable(button("Start steering"), "Start steering").tap()
        showsEventually("Steer on", problem: "The app did not switch steering on")
        _ = focus(field("Paste field"), "paste field")
        typeControl("\n", whilePageShows: "Steer on")
        showsEventually("Steer checked", problem: "Ctrl+Enter did not reach the app as the steering chord")
        XCTAssertTrue(hasValue(input, copied) && shows("Pasted 1") && shows("Steered 1"),
                      "The steering press let a paste through")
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
    private func swipe(_ row: XCUIElement, action: String) {
        for _ in 0..<2 {
            let start = row.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.5))
            let end = row.coordinate(withNormalizedOffset: CGVector(dx: 0.4, dy: 0.5))
            start.press(forDuration: 0.05, thenDragTo: end)
            if visibleEnabled(button(action), timeout: 2) {
                hittable(button(action), action).tap()
                return
            }
        }
        XCTFail("No \(action) action after swipe")
    }

    @MainActor
    func expectTimeout() {
        XCTAssertTrue(app.staticTexts["The server did not respond in time."].waitForExistence(timeout: patience))
        XCTAssertTrue(visibleEnabled(row("Stalled")))
    }

    @MainActor
    func testLauncher() {
        continueAfterFailure = false
        app.launch()
        XCTAssertTrue(visibleEnabled(field("Server URL")))
        let connect = button("Connect").firstMatch
        XCTAssertTrue(connect.waitForExistence(timeout: patience))
        XCTAssertFalse(connect.isEnabled)
        XCTAssertFalse(field("Name").firstMatch.exists)
        XCTAssertTrue(app.frame.contains(field("Server URL").firstMatch.frame))
        XCTAssertTrue(app.frame.contains(connect.frame))
        enterInitialURL("invalid")
        hittable(button("Connect"), "Connect").tap()
        XCTAssertTrue(app.staticTexts["Enter a complete HTTP or HTTPS server URL."].waitForExistence(timeout: patience))
        enterInitialURL(fixtureURL)
        XCTAssertTrue(connect.isEnabled)
        startPage { hittable(button("Connect"), "Connect").tap() }
        XCTAssertTrue(loads(button("Reload fixture"), row: "127.0.0.1"))
        hittable(button("Reload fixture"), "Reload fixture").tap()
        XCTAssertTrue(loads(button("Return from reload"), row: "127.0.0.1"))
        XCTAssertTrue(visibleEnabled(button("Return from reload")))
        app.terminate()
        startPage { app.launch() }
        let guide = app.links.matching(NSPredicate(format: "label == %@", "External guide"))
        XCTAssertTrue(loads(guide, row: "127.0.0.1"))
        hittable(guide, "External guide").tap()
        let prompt = app.alerts["Open external link?"]
        XCTAssertTrue(prompt.waitForExistence(timeout: patience))
        prompt.buttons["Cancel"].tap()
        XCTAssertTrue(visibleEnabled(button("Restored fixture")))
        let file = app.webViews.buttons.matching(NSPredicate(format: "label CONTAINS[c] 'file'"))
        hittable(file, "file input").tap()
        let choose = app.descendants(matching: .any).matching(NSPredicate(format: "label IN {'Choose File', 'Choose Files'}")).firstMatch
        let picker = app.descendants(matching: .any).matching(NSPredicate(format: "label IN {'Recents', 'Browse', 'On My iPhone', 'On My iPad', 'iCloud Drive'}")).firstMatch
        _ = poll(patience) { choose.exists || picker.exists }
        if choose.exists { choose.tap() }
        XCTAssertTrue(picker.waitForExistence(timeout: patience))
        hittable(app.buttons.matching(NSPredicate(format: "label == 'Cancel' OR identifier == 'Cancel'")), "picker Cancel").tap()
        XCTAssertTrue(picker.waitForNonExistence(timeout: patience))
        hittable(button("Restored fixture"), "Restored fixture").tap()
        XCTAssertTrue(visibleEnabled(button("Add Server")))
        let current = hittable(row("127.0.0.1"), "Current server")
        swipe(current, action: "Edit")
        expectFieldValue(fixtureURL)
        focus(field("Name"), "Name field").typeText("Synthetic")
        hittable(button("Save"), "Save server").tap()
        XCTAssertTrue(row("Synthetic").firstMatch.waitForExistence(timeout: patience))
        XCTAssertTrue(visibleEnabled(button("Add Server")))
        addServer(failureURL, named: "Failure")
        XCTAssertTrue(loads(text("The server returned HTTP 502."), row: "Failure"))
        let failure = hittable(row("Failure"), "Failure")
        failure.tap()
        XCTAssertTrue(loads(text("The server returned HTTP 503."), row: "Failure"))
        addServer(stalledURL, named: "Stalled")
        expectTimeout()
        let stalled = hittable(row("Stalled"), "Stalled")
        XCTAssertTrue(poll(patience) {
            pollMatch(row("Stalled"))?.tap()
            return app.staticTexts["Connecting"].waitForExistence(timeout: 2)
        })
        hittable(button("Cancel"), "Cancel connecting").tap()
        XCTAssertTrue(visibleEnabled(button("Add Server")))
        XCTAssertFalse(app.staticTexts["Connecting"].exists)
        swipe(stalled, action: "Remove")
        XCTAssertTrue(row("Stalled").firstMatch.waitForNonExistence(timeout: patience))
        hittable(button("Cancel"), "Cancel chooser").tap()
        expectPage("Restored fixture")
        if isIPad {
            hittable(button("Close window"), "Close window").tap()
        } else {
            hittable(button("Restored fixture"), "Restored fixture").tap()
        }
        XCTAssertTrue(visibleEnabled(button("Add Server")))
        app.terminate()
        app.launch()
        XCTAssertTrue(visibleEnabled(button("Add Server")))
        XCTAssertTrue(row("Synthetic").firstMatch.waitForExistence(timeout: patience))
        rotate(to: .landscapeLeft, settling: "Add Server")
        XCTAssertTrue(visibleEnabled(button("Add Server")))
        rotate(to: .portrait, settling: "Add Server")
        startPage { hittable(row("Synthetic"), "Synthetic").tap() }
        XCTAssertTrue(loads(button("Restored fixture"), row: "Synthetic"))
        expectPage("Restored fixture")
        checkHardwarePasteShortcut()
        app.terminate()
    }
}
