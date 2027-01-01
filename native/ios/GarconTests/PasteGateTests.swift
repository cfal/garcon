import UIKit
import WebKit
import XCTest
@testable import Garcon

private final class PasteProbe {
    var pasted: [WKWebView] = []
}

@MainActor
private func awaitPageState(
    _ session: BrowserSession, _ script: String, is expected: String,
    file: StaticString = #filePath, line: UInt = #line
) async throws {
    var observed = ""
    for _ in 0..<200 {
        observed = try await session.webView.evaluateJavaScript(script) as? String ?? ""
        if observed == expected { return }
        try await Task.sleep(for: .milliseconds(50))
    }
    XCTFail("Page state is \(observed), expected \(expected)", file: file, line: line)
}

final class PasteGateTests: XCTestCase {
    override func setUp() async throws {
        try await super.setUp()
        try await TestSupport.warmUpWebKit()
    }

    @MainActor
    private func liveSession(path: String = "") async throws -> (SessionFixture, PasteProbe) {
        let server = try await loopbackServer()
        let probe = PasteProbe()
        let fixture = try SessionFixture(server, path: path, paste: { probe.pasted.append($0) })
        addTeardownBlock { await MainActor.run { fixture.session.retire() } }
        try await fixture.waitForDocument()
        XCTAssertTrue(fixture.session.canInteract)
        return (fixture, probe)
    }

    @MainActor
    func testOnlyControlCommandOrOptionChordsAndFunctionKeysArmPaste() {
        for flags: UIKeyModifierFlags in [[], .shift] {
            XCTAssertFalse(BrowserSession.pasteKey(.keyboardV, modifiers: flags))
        }
        for flags: UIKeyModifierFlags in [.control, .alternate, .command, [.control, .shift]] {
            XCTAssertTrue(BrowserSession.pasteKey(.keyboardV, modifiers: flags))
        }
        XCTAssertTrue(BrowserSession.pasteKey(.keyboardF1, modifiers: []))
        XCTAssertTrue(BrowserSession.pasteKey(.keyboardF12, modifiers: [.shift]))
        XCTAssertFalse(BrowserSession.pasteKey(.keyboardA, modifiers: []))
        for code in [UIKeyboardHIDUsage.keyboardLeftControl, .keyboardLeftAlt, .keyboardLeftGUI,
                     .keyboardRightControl, .keyboardRightAlt, .keyboardRightGUI] {
            XCTAssertFalse(BrowserSession.pasteKey(code, modifiers: [.control, .alternate, .command]))
        }
    }

    @MainActor
    func testBridgePasteNeedsAQualifyingPressAndRunsOncePerPress() async throws {
        let (fixture, probe) = try await liveSession()
        let session = fixture.session
        let request = "window.__GARCON_NATIVE__.keyboard.paste(); true"

        session.requestPaste()
        session.notePasteKey(.keyboardA, modifiers: [])
        session.notePasteKey(.keyboardLeftAlt, modifiers: [.alternate])
        session.requestPaste()
        XCTAssertTrue(probe.pasted.isEmpty)

        session.notePasteKey(.keyboardV, modifiers: [.alternate])
        fixture.advanceClock(by: 0.9)
        _ = try await session.webView.evaluateJavaScript(request)
        try await eventually("First native paste") { probe.pasted.count == 1 }
        XCTAssertTrue(probe.pasted.first === session.webView)
        XCTAssertFalse(session.pasteArmed)
        session.requestPaste()
        XCTAssertEqual(probe.pasted.count, 1)

        session.notePasteKey(.keyboardF4, modifiers: [])
        session.requestPaste()
        XCTAssertEqual(probe.pasted.count, 2)
    }

    @MainActor
    func testBridgePasteIsIgnoredOneSecondAfterThePress() async throws {
        let (fixture, probe) = try await liveSession()
        let session = fixture.session

        session.notePasteKey(.keyboardV, modifiers: [.control])
        fixture.advanceClock(by: 1.1)
        session.requestPaste()
        XCTAssertTrue(probe.pasted.isEmpty)

        session.notePasteKey(.keyboardV, modifiers: [.control])
        session.requestPaste()
        XCTAssertEqual(probe.pasted.count, 1)
    }

    @MainActor
    func testBridgePasteIsIgnoredWhileThePageIsNotLive() async throws {
        let (fixture, probe) = try await liveSession()
        let session = fixture.session

        session.notePasteKey(.keyboardV, modifiers: [.control])
        session.setLive(false)
        XCTAssertFalse(session.pasteArmed)
        session.notePasteKey(.keyboardV, modifiers: [.control])
        XCTAssertFalse(session.pasteArmed)
        session.requestPaste()
        XCTAssertTrue(probe.pasted.isEmpty)

        session.setLive(true)
        session.requestPaste()
        XCTAssertTrue(probe.pasted.isEmpty)
    }

    @MainActor
    func testAnArmedPasteDoesNotSurviveAReload() async throws {
        let (fixture, probe) = try await liveSession()
        let session = fixture.session
        session.notePasteKey(.keyboardV, modifiers: [.control])
        XCTAssertTrue(session.pasteArmed)

        session.reload()
        try await fixture.waitForDocument(2)

        XCTAssertTrue(session.canInteract)
        XCTAssertFalse(session.pasteArmed)
        session.requestPaste()
        XCTAssertTrue(probe.pasted.isEmpty)
    }

    @MainActor
    func testAPasteRequestFromAnIframeIsIgnoredAndKeepsThePressArmed() async throws {
        let (fixture, probe) = try await liveSession(path: "paste")
        let session = fixture.session
        session.notePasteKey(.keyboardV, modifiers: [.control])
        XCTAssertTrue(session.pasteArmed)
        _ = try await session.webView.evaluateJavaScript("""
        window.environmentEvents = 0
        document.querySelector('iframe').contentWindow.askPaste()
        window.webkit.messageHandlers.garconKeyboard.postMessage('environment')
        true
        """)
        try await awaitPageState(session, "String(window.environmentEvents)", is: "1")

        XCTAssertTrue(probe.pasted.isEmpty)
        XCTAssertTrue(session.pasteArmed)
        _ = try await session.webView.evaluateJavaScript("window.__GARCON_NATIVE__.keyboard.paste(); true")
        try await eventually("Main frame paste") { probe.pasted.count == 1 }
        XCTAssertFalse(session.pasteArmed)
        session.requestPaste()
        XCTAssertEqual(probe.pasted.count, 1)
    }

    @MainActor
    func testExternalPromptDropsAnArmedPaste() async throws {
        let server = try await loopbackServer()
        let store = try SelectionStore(file: temporaryStoreFile())
        let deployment = try Deployment.parse(server.base)
        try store.select(deployment, name: "Work")
        try store.saveScene("paste-prompt", deployment: deployment, url: deployment.url)
        let fixture = try sceneFixture(store: store, id: "paste-prompt")
        let controller = fixture.controller
        addTeardownBlock {
            await MainActor.run { _ = controller.presentedViewController?.dismiss(animated: false) }
        }
        controller.connect(.restore)
        try await eventually { controller.live?.canInteract == true }
        let session = try XCTUnwrap(controller.live)
        session.notePasteKey(.keyboardV, modifiers: [.control])
        XCTAssertTrue(session.pasteArmed)

        session.onEvent?(session, .external(try XCTUnwrap(URL(string: "https://docs.example.test/guide"))))

        XCTAssertFalse(session.pasteArmed)
        try await eventually("External link prompt") { controller.presentedViewController != nil }
    }

    @MainActor
    func testBridgePastePastesThePasteboardIntoTheFocusedField() async throws {
        let server = try await loopbackServer()
        let fixture = try SessionFixture(server)
        addTeardownBlock { await MainActor.run { fixture.session.retire() } }
        try await fixture.waitForDocument()
        let session = fixture.session
        addTeardownBlock { await MainActor.run { UIPasteboard.general.items = [] } }
        UIPasteboard.general.string = "first line\nsecond line"

        XCTAssertTrue(session.webView.becomeFirstResponder())
        _ = try await session.webView.evaluateJavaScript("""
        (() => {
          const field = document.createElement('textarea');
          field.id = 'paste-target';
          window.pasteTexts = [];
          field.addEventListener('paste', (event) => window.pasteTexts.push(event.clipboardData.getData('text/plain')));
          document.body.append(field);
          field.focus();
          return true;
        })()
        """)
        let focused = try await session.webView.evaluateJavaScript("document.activeElement.id")
        XCTAssertEqual(focused as? String, "paste-target")

        session.notePasteKey(.keyboardV, modifiers: [.alternate])
        _ = try await session.webView.evaluateJavaScript("window.__GARCON_NATIVE__.keyboard.paste(); true")

        let state = "JSON.stringify([window.pasteTexts.map(text => text.replace(/\\r\\n/g, '\\n')), document.getElementById('paste-target').value])"
        let expected = "[[\"first line\\nsecond line\"],\"first line\\nsecond line\"]"
        try await awaitPageState(session, state, is: expected)
    }
}
