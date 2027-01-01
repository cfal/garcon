import Network
import UIKit
import WebKit
import XCTest
@testable import Garcon

@MainActor
final class LoopbackServer {
    var hang = true
    var rejectRoot = false
    private let listener: NWListener
    private var stopped = false
    private var startup: Result<Void, Error>?
    private var connections: [NWConnection] = []
    private(set) var requests: [String] = []
    private(set) var base = ""

    init() throws {
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
        listener = try NWListener(using: parameters)
    }

    func start() async throws {
        listener.newConnectionHandler = { [weak self] connection in
            MainActor.assumeIsolated {
                guard let self, !self.stopped else { connection.cancel(); return }
                self.connections.append(connection)
                connection.start(queue: .main)
                self.read(connection, Data())
            }
        }
        listener.stateUpdateHandler = { [weak self] state in
            MainActor.assumeIsolated {
                guard let self, self.startup == nil else { return }
                switch state {
                case .ready: self.startup = .success(())
                case .failed(let error): self.startup = .failure(error)
                case .cancelled: self.startup = .failure(CancellationError())
                default: break
                }
            }
        }
        listener.start(queue: .main)
        try await eventually("Loopback listener readiness") { self.startup != nil }
        try XCTUnwrap(startup).get()
        guard let port = listener.port, port.rawValue != 0 else {
            throw PolicyError("Ready listener has no assigned port.")
        }
        base = "http://127.0.0.1:\(port.rawValue)/allowed/"
    }

    func stop() {
        guard !stopped else { return }
        stopped = true
        listener.stateUpdateHandler = nil
        listener.newConnectionHandler = nil
        listener.cancel()
        for connection in connections { connection.cancel() }
        connections.removeAll()
    }

    private func read(_ connection: NWConnection, _ previous: Data) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 16384) { [weak self] bytes, _, complete, error in
            guard let bytes, error == nil else { connection.cancel(); return }
            let data = previous + bytes
            let request = String(decoding: data, as: UTF8.self)
            MainActor.assumeIsolated {
                guard let self, !self.stopped else { return }
                if request.contains("\r\n\r\n"), let path = request.split(separator: " ").dropFirst().first {
                    self.respond(connection, path: String(path))
                } else if !complete && data.count < 65536 {
                    self.read(connection, data)
                } else {
                    connection.cancel()
                }
            }
        }
    }

    private func respond(_ connection: NWConnection, path: String) {
        requests.append(path)
        var status = "200 OK"
        var headers = ""
        var body = "<html><body>Next</body></html>"
        switch path {
        case "/allowed/hung" where hang: return
        case "/allowed/" where rejectRoot: status = "502 Bad Gateway"
        case "/allowed/502":
            status = "502 Bad Gateway"
            body = ""
        case "/allowed/committed":
            body = "<iframe src=\"/allowed/hung\"></iframe>"
        case "/allowed/302", "/allowed/307", "/allowed/308":
            status = "\(path.suffix(3)) Redirect"
            headers = "Location: /escape\r\n"
        case "/allowed/frame":
            body = """
            <script>
            window.webkit.messageHandlers.garconAppearance.postMessage('#ff0000')
            window.webkit.messageHandlers.garconKeyboard.postMessage('on')
            parent.postMessage(typeof window.__GARCON_NATIVE__, '*')
            </script>
            """
        case "/allowed/":
            body = """
            <!doctype html><head><script>
            window.__GARCON_NATIVE__.appearance.setBackgroundColor('#123456')
            window.addEventListener('message', event => { window.frameHost = event.data })
            </script></head><body>
            <iframe src="/allowed/frame"></iframe><iframe src="/escape"></iframe>
            <a id="fragment" target="_blank" href="#details">Details</a>
            <a id="query" target="_blank" href="https://docs.example.test/guide?filter[status]=open&amp;title=A|B&amp;x=^GSPC">Query</a>
            <a id="inside" target="_blank" href="/allowed/next">Inside</a>
            <a id="outside" target="_blank" href="https://docs.example.test/guide">Outside</a>
            <div style="height:4000px"></div><div id="details" tabindex="-1">Details</div>
            </body>
            """
        default: break
        }
        let response = "HTTP/1.1 \(status)\r\n\(headers)Content-Type: text/html\r\nContent-Length: \(body.utf8.count)\r\nConnection: close\r\n\r\n\(body)"
        connection.send(content: Data(response.utf8), contentContext: .finalMessage, isComplete: true,
                        completion: .contentProcessed { _ in })
    }
}

@MainActor
final class SessionFixture {
    let session: BrowserSession
    var failure: String?
    var external: [String] = []
    var actions: [String] = []
    var lost = false

    private final class Clock {
        var time: TimeInterval = 0
    }

    private let clock = Clock()

    init(_ server: LoopbackServer, path: String = "", timeout: Duration = .seconds(120)) throws {
        let deployment = try Deployment.parse(server.base)
        let time = clock
        session = try BrowserSession(deployment: deployment, timeout: timeout, clock: { time.time })
        let window = try keyWindow()
        session.webView.frame = window.bounds
        window.addSubview(session.webView)
        session.onEvent = { [weak self] sender, event in
            switch event {
            case .committed: sender.setLive(true)
            case .failed(let message): self?.failure = message
            case .external(let target): self?.external.append(target.absoluteString)
            case .chooser: self?.actions.append("chooser")
            case .reload: self?.actions.append("reload")
            case .close: self?.actions.append("close")
            case .lost: self?.lost = true
            default: break
            }
        }
        session.connect(to: try XCTUnwrap(CanonicalURL.parse(server.base + path)))
    }

    func terminate(at time: TimeInterval) {
        clock.time = time
        session.webViewWebContentProcessDidTerminate(session.webView)
    }

    func waitForDocument(_ count: Int = 1, file: StaticString = #filePath, line: UInt = #line) async throws {
        try await eventually("Document \(count)", file: file, line: line) {
            self.session.document == count && !self.session.webView.isLoading
        }
    }
}

private extension BrowserSession {
    func runScript(_ script: String) async throws {
        let started = ContinuousClock.now
        defer {
            let elapsed = started.duration(to: .now)
            if elapsed > .seconds(10) { print("Script finished after \(elapsed): \(script)") }
        }
        _ = try await webView.evaluateJavaScript(script + "\n;true")
    }

    func scrollState() async -> String {
        let scroll = webView.scrollView
        let native = [
            "offset \(scroll.contentOffset)", "content \(scroll.contentSize)",
            "zoom \(scroll.zoomScale) in \(scroll.minimumZoomScale)...\(scroll.maximumZoomScale)",
            "inset \(scroll.contentInset)", "adjusted inset \(scroll.adjustedContentInset)",
            "safe area \(webView.safeAreaInsets)", "view \(webView.frame)",
            "window \(String(describing: webView.window?.bounds))",
        ].joined(separator: ", ")
        let page = try? await webView.evaluateJavaScript("""
        JSON.stringify({
            scrollY, innerWidth, innerHeight, scrollHeight: document.documentElement.scrollHeight,
            scale: visualViewport.scale, hash: location.hash, visibility: document.visibilityState,
            focused: document.activeElement.id, now: Math.round(performance.now()),
            paint: performance.getEntriesByType('paint').map(entry => [entry.name, Math.round(entry.startTime)])
        })
        """) as? String
        return "Native: \(native). Page: \(page ?? "no answer")."
    }

    func openFragment(file: StaticString = #filePath, line: UInt = #line) async throws {
        webView.scrollView.setContentOffset(CGPoint(x: 0, y: -webView.scrollView.adjustedContentInset.top), animated: false)
        let above = try await webView.evaluateJavaScript("""
        (() => {
            window.scrollTo(0, 0);
            document.getElementById('query').focus();
            const rect = document.getElementById('details').getBoundingClientRect();
            const viewport = window.visualViewport;
            return document.activeElement.id === 'query'
                && rect.top >= viewport.offsetTop + viewport.height;
        })()
        """) as? Bool
        guard above == true else {
            let message = "#details was not below the visible area before click. \(await scrollState())"
            XCTFail(message, file: file, line: line)
            throw PolicyError(message)
        }
        try await runScript("document.getElementById('fragment').click()")
        let visible = """
        (() => {
            const rect = document.getElementById('details').getBoundingClientRect();
            const viewport = window.visualViewport;
            return document.activeElement.id === 'details'
                && rect.bottom > viewport.offsetTop && rect.top < viewport.offsetTop + viewport.height
                && rect.right > viewport.offsetLeft && rect.left < viewport.offsetLeft + viewport.width;
        })()
        """
        for _ in 0..<500 {
            if try await webView.evaluateJavaScript(visible) as? Bool == true { return }
            try await Task.sleep(for: .milliseconds(50))
        }
        let message = "The link did not focus and reveal #details. \(await scrollState())"
        XCTFail(message, file: file, line: line)
        throw PolicyError(message)
    }

    func startHungReload(on server: LoopbackServer) async throws {
        try await runScript("history.replaceState(null, '', '/allowed/hung')")
        try await eventually { lastCommitted?.text == server.base + "hung" }
        reload()
        try await eventually { server.requests.contains("/allowed/hung") }
    }
}

final class BrowserSessionTests: XCTestCase {
    override func setUp() async throws {
        try await super.setUp()
        try await TestSupport.warmUpWebKit()
    }

    @MainActor
    private func startServer() async throws -> LoopbackServer {
        let server = try LoopbackServer()
        addTeardownBlock { await MainActor.run { server.stop() } }
        try await server.start()
        return server
    }

    @MainActor
    func testConnectBridgeFramesAppearanceAndRetirement() async throws {
        let server = try await startServer()
        let fixture = try SessionFixture(server)
        let session = fixture.session
        defer { session.retire() }
        try await fixture.waitForDocument()
        let shape = try await session.webView.evaluateJavaScript("""
        [window.__GARCON_NATIVE__.version, typeof window.__GARCON_NATIVE__.keyboard,
         typeof window.__GARCON_NATIVE__.lifecycle.requestReload, typeof window.ipc,
         typeof window.__TAURI_INTERNALS__, window.frameHost].join(',')
        """) as? String
        XCTAssertEqual(shape, "1,object,function,undefined,undefined,undefined")
        XCTAssertTrue(server.requests.contains("/allowed/frame"))
        XCTAssertFalse(server.requests.contains("/escape"))
        XCTAssertFalse(session.steerActive)
        XCTAssertEqual(session.background, UIColor(red: 18 / 255, green: 52 / 255, blue: 86 / 255, alpha: 1))
        try await fixture.session.runScript("history.pushState(null, '', '/allowed/chat#message')")
        try await eventually { session.lastCommitted?.text == server.base + "chat#message" }
        try await fixture.session.runScript("window.__GARCON_NATIVE__.keyboard.setSteerShortcutActive(true)")
        try await eventually { session.steerActive }
        session.setLive(false)
        XCTAssertFalse(session.steerActive)
        session.setLive(true)
        XCTAssertTrue(session.steerActive)
        session.retire()
        fixture.terminate(at: 1)
        session.reload()
        XCTAssertNil(session.pendingNavigation)
        XCTAssertNil(session.webView.superview)
        XCTAssertNil(session.webView.navigationDelegate)
        XCTAssertNil(session.webView.uiDelegate)
    }

    @MainActor
    func testPushStateOutsideMountStopsSteeringAndReloadsAllowedPath() async throws {
        let server = try await startServer()
        let fixture = try SessionFixture(server)
        let session = fixture.session
        defer { session.retire() }
        try await fixture.waitForDocument()
        try await fixture.session.runScript("history.pushState(null, '', '/allowed/chat')")
        try await eventually { session.lastCommitted?.text == server.base + "chat" }
        try await fixture.session.runScript("window.__GARCON_NATIVE__.keyboard.setSteerShortcutActive(true)")
        try await eventually { session.steerActive }
        try await fixture.session.runScript("history.pushState(null, '', '/escape')")
        try await eventually { session.webView.url?.absoluteString.hasSuffix("/escape") == true }
        XCTAssertFalse(session.steerActive)
        XCTAssertNil(session.currentURL)
        XCTAssertEqual(session.lastCommitted?.text, server.base + "chat")
        let beforeReload = server.requests.count
        session.reload()
        try await fixture.waitForDocument(2)
        XCTAssertTrue(server.requests.dropFirst(beforeReload).contains("/allowed/chat"))
        XCTAssertEqual(session.lastCommitted?.text, server.base + "chat")
        XCTAssertFalse(session.steerActive)
        try await fixture.session.runScript("window.__GARCON_NATIVE__.keyboard.setSteerShortcutActive(true)")
        try await eventually { session.steerActive }
    }

    @MainActor
    func testMediaPlaybackConfiguration() throws {
        let session = try BrowserSession(deployment: Deployment.parse("https://example.test/"))
        defer { session.retire() }
        XCTAssertTrue(session.webView.configuration.allowsInlineMediaPlayback)
        XCTAssertTrue(session.webView.configuration.mediaTypesRequiringUserActionForPlayback.isEmpty)
    }

    @MainActor
    func testRedirectsAndHTTPFailures() async throws {
        let server = try await startServer()
        for code in ["302", "307", "308", "502"] {
            let fixture = try SessionFixture(server, path: code)
            defer { fixture.session.retire() }
            try await eventually { fixture.failure != nil }
            let expected = code == "502" ? "The server returned HTTP 502." : "Server redirected outside its mount."
            XCTAssertEqual(fixture.failure, expected, code)
            XCTAssertEqual(fixture.session.document, 0)
        }
        XCTAssertFalse(server.requests.contains("/escape"))
    }

    @MainActor
    func testConnectionLimitIsTenSeconds() {
        XCTAssertEqual(SceneController(app: AppDelegate(), id: "limit").sessionTimeout, .seconds(10))
    }

    @MainActor
    func testTimeoutAndRefusal() async throws {
        let server = try await startServer()
        let stalled = try SessionFixture(server, path: "hung", timeout: .seconds(8))
        defer { stalled.session.retire() }
        try await eventually { stalled.failure != nil }
        XCTAssertEqual(stalled.failure, "The server did not respond in time.")
        XCTAssertTrue(server.requests.contains("/allowed/hung"))
        server.stop()
        let refused = try SessionFixture(server)
        defer { refused.session.retire() }
        try await eventually { refused.failure != nil }
        XCTAssertEqual(refused.failure, "Unable to load the server.")
    }

    @MainActor
    func testNewWindowActions() async throws {
        let server = try await startServer()
        for useLink in [true, false] {
            let fixture = try SessionFixture(server)
            defer { fixture.session.retire() }
            try await fixture.waitForDocument()
            let preferences = fixture.session.webView.configuration.preferences
            XCTAssertFalse(preferences.javaScriptCanOpenWindowsAutomatically)
            preferences.javaScriptCanOpenWindowsAutomatically = true
            try await fixture.session.runScript(useLink ? "document.getElementById('outside').click()" :
                "void window.open('https://docs.example.test/guide')")
            try await eventually { !fixture.external.isEmpty }
            try await fixture.session.runScript(useLink ? "document.getElementById('inside').click()" :
                "void window.open('/allowed/next')")
            try await fixture.waitForDocument(2)
            XCTAssertEqual(fixture.external, ["https://docs.example.test/guide"])
            XCTAssertEqual(fixture.session.lastCommitted?.text, server.base + "next")
        }
    }

    @MainActor
    func testBridgeCanInterruptLiveReload() async throws {
        let cases: [(String, [String], [String])] = [
            ("window.__GARCON_NATIVE__.lifecycle.requestReload()", ["reload"], []),
            ("window.__GARCON_NATIVE__.requestServerChooser()", ["chooser"], []),
            ("window.__GARCON_NATIVE__.lifecycle.reportReady()", [], []),
            ("document.getElementById('outside').target = '_self'; document.getElementById('outside').click()", [],
             ["https://docs.example.test/guide"])
        ]
        for (script, expected, external) in cases {
            let server = try await startServer()
            defer { server.stop() }
            let fixture = try SessionFixture(server)
            let session = fixture.session
            defer { session.retire() }
            try await fixture.waitForDocument()
            try await session.startHungReload(on: server)
            try await session.runScript(script)
            try await eventually { session.canInteract && fixture.actions == expected && fixture.external == external }
            XCTAssertNil(fixture.failure, script)
        }
    }

    @MainActor
    func testReloadRedirectOutsideMountFailsBeforeDeadline() async throws {
        let server = try await startServer()
        let fixture = try SessionFixture(server)
        let session = fixture.session
        defer { session.retire() }
        try await fixture.waitForDocument()
        try await session.runScript("history.replaceState(null, '', '/allowed/302')")
        try await eventually { session.lastCommitted?.text == server.base + "302" }
        session.reload()
        try await eventually { fixture.failure != nil }
        XCTAssertEqual(fixture.failure, "Server redirected outside its mount.")
        XCTAssertTrue(server.requests.contains("/allowed/302"))
        XCTAssertFalse(server.requests.contains("/escape"))
        XCTAssertEqual(session.document, 1)
    }

    @MainActor
    func testUnexplainedPolicyInterruptionFailsImmediately() async throws {
        let server = try await startServer()
        for connecting in [true, false] {
            let fixture = try SessionFixture(server, path: connecting ? "hung" : "")
            let session = fixture.session
            defer { session.retire() }
            if !connecting {
                try await fixture.waitForDocument()
                session.reload()
            }
            let pending = try XCTUnwrap(session.pendingNavigation)
            session.webView(session.webView, didFailProvisionalNavigation: pending,
                            withError: NSError(domain: "WebKitErrorDomain", code: 102))
            XCTAssertEqual(fixture.failure, "Unable to load the server.")
            XCTAssertFalse(session.isLoading)
            if !connecting {
                fixture.terminate(at: 1)
                let recovery = try XCTUnwrap(session.pendingNavigation)
                session.webView(session.webView, didFailProvisionalNavigation: recovery,
                                withError: NSError(domain: "WebKitErrorDomain", code: 102))
                XCTAssertTrue(fixture.lost)
                XCTAssertFalse(session.isLoading)
            }
        }
    }

    @MainActor
    func testPageCanReplaceSlowReloadWithoutFalseRedirect() async throws {
        for replacement in ["location.reload()", "location.assign('/allowed/next')"] {
            let server = try await startServer()
            defer { server.stop() }
            let fixture = try SessionFixture(server)
            let session = fixture.session
            defer { session.retire() }
            try await fixture.waitForDocument()
            try await session.startHungReload(on: server)
            server.hang = false
            try await fixture.session.runScript(replacement)
            try await fixture.waitForDocument(2)
            XCTAssertNil(fixture.failure)
            XCTAssertTrue(session.canInteract)
            XCTAssertEqual(session.lastCommitted?.text, server.base + (replacement == "location.reload()" ? "hung" : "next"))
        }
    }

    @MainActor
    func testBridgeActionsAndFragmentPopup() async throws {
        let server = try await startServer()
        let fixture = try SessionFixture(server)
        let session = fixture.session
        defer { session.retire() }
        try await fixture.waitForDocument()
        session.webView.configuration.preferences.javaScriptCanOpenWindowsAutomatically = true
        for _ in 1...2 {
            try await session.openFragment()
            try await eventually { session.lastCommitted?.text == server.base + "#details" }
            let state = await session.scrollState()
            XCTAssertEqual(session.document, 1, state)
            XCTAssertFalse(session.isLoading, state)
            XCTAssertTrue(session.canInteract, state)
        }
        try await fixture.session.runScript("document.getElementById('query').click()")
        try await eventually { !fixture.external.isEmpty }
        XCTAssertEqual(fixture.external.first?.removingPercentEncoding, "https://docs.example.test/guide?filter[status]=open&title=A|B&x=^GSPC")
        try await fixture.session.runScript("window.__GARCON_NATIVE__.requestServerChooser()")
        try await eventually { fixture.actions == ["chooser"] }
        try await fixture.session.runScript("window.__GARCON_NATIVE__.lifecycle.requestReload()")
        try await eventually { fixture.actions == ["chooser", "reload"] }
        if UIApplication.shared.supportsMultipleScenes {
            try await fixture.session.runScript("window.__GARCON_NATIVE__.closeWindow()")
            try await eventually { fixture.actions == ["chooser", "reload", "close"] }
        }
    }

    @MainActor
    func testPadClearsAssistantOnRead() async throws {
        try XCTSkipUnless(UIDevice.current.userInterfaceIdiom == .pad)
        let view = GarconWebView(frame: .zero, configuration: WKWebViewConfiguration())
        let item = view.inputAssistantItem
        let group = UIBarButtonItemGroup(barButtonItems: [UIBarButtonItem(systemItem: .add)], representativeItem: nil)
        item.leadingBarButtonGroups = [group]
        item.trailingBarButtonGroups = [group]
        XCTAssertTrue(view.inputAssistantItem === item)
        XCTAssertTrue(item.leadingBarButtonGroups.isEmpty)
        XCTAssertTrue(item.trailingBarButtonGroups.isEmpty)
        XCTAssertNil(view.inputAccessoryView)
    }

    @MainActor
    func testSceneRestoreChooserCancelAndCloseRollback() async throws {
        let server = try await startServer()
        let store = try SelectionStore(file: temporaryStoreFile())
        let deployment = try Deployment.parse(server.base)
        try store.select(deployment, name: "Work")
        try store.saveScene("test", deployment: deployment, url: deployment.url)
        let fixture = try sceneFixture(store: store, id: "test")
        let controller = fixture.controller
        let chooser = fixture.chooser
        controller.connect(.restore)
        try await eventually { controller.live?.canInteract == true }
        XCTAssertEqual(chooser.model.status, .selection)
        let session = try XCTUnwrap(controller.live)
        try await eventually { !session.webView.isLoading }
        try await session.runScript("window.__GARCON_NATIVE__.keyboard.setSteerShortcutActive(true)")
        try await eventually { session.steerActive }
        try await session.runScript("""
        document.title = 'keys';
        window.addEventListener('garcon-native-key', event => { document.title += ' ' + event.detail.action; });
        """)
        let command = try XCTUnwrap(controller.keyCommands?.first { $0.input == "\r" && $0.modifierFlags.contains(.control) })
        _ = controller.perform(command.action, with: nil)
        try await eventually { session.webView.title == "keys steer-or-submit" }
        controller.chooseInPlace()
        XCTAssertNil(controller.keyCommands?.first { $0.input == "\r" && $0.modifierFlags.contains(.control) })
        XCTAssertFalse(session.webView.isUserInteractionEnabled)
        XCTAssertTrue(session.webView.accessibilityElementsHidden)
        try await session.runScript("""
        if (document.title !== 'keys steer-or-submit') throw new Error('Unexpected steering events');
        window.__GARCON_NATIVE__.keyboard.setSteerShortcutActive(false)
        window.__GARCON_NATIVE__.keyboard.setPointerPolicy([{x:0,y:0,width:20,height:20}])
        window.__GARCON_NATIVE__.appearance.setBackgroundColor('#00ff00')
        """)
        try await eventually { session.background.isEqual(UIColor(red: 0, green: 1, blue: 0, alpha: 1)) }
        XCTAssertFalse(session.secondary(at: CGPoint(x: 40, y: 40), flags: []))
        XCTAssertTrue(controller.chooserVisible)
        XCTAssertNil(store.scene("test"))
        controller.saveRoute()
        XCTAssertNil(store.scene("test"))
        _ = chooser.performAction?(.cancel)
        XCTAssertTrue(controller.live === session)
        XCTAssertTrue(session.canInteract)
        XCTAssertTrue(session.webView.isUserInteractionEnabled)
        XCTAssertFalse(session.webView.accessibilityElementsHidden)
        XCTAssertFalse(session.steerActive)
        let pointer = session.webView.pointer
        XCTAssertFalse(pointer.intercepts(CGPoint(x: 10, y: 10), in: controller.view.bounds, zoom: 1, minimumZoom: 1))
        XCTAssertTrue(pointer.intercepts(CGPoint(x: 40, y: 40), in: controller.view.bounds, zoom: 1, minimumZoom: 1))
        XCTAssertEqual(session.background, UIColor(red: 0, green: 1, blue: 0, alpha: 1))
        XCTAssertEqual(store.restoreScene("test")?.url, deployment.url)
        controller.beginClose()
        XCTAssertFalse(session.webView.isUserInteractionEnabled)
        XCTAssertTrue(session.webView.accessibilityElementsHidden)
        XCTAssertNil(store.scene("test"))
        controller.rollbackClose()
        XCTAssertTrue(session.webView.isUserInteractionEnabled)
        XCTAssertFalse(session.webView.accessibilityElementsHidden)
        XCTAssertEqual(store.restoreScene("test")?.url, deployment.url)
        controller.chooseInPlace()
        _ = chooser.performAction?(.connect(url: String(server.base.dropLast()), name: "Work"))
        XCTAssertEqual(session.document, 1)
        XCTAssertTrue(controller.live === session)
        XCTAssertTrue(session.canInteract)
        XCTAssertFalse(controller.chooserVisible)
        try await eventually { !session.webView.isLoading }
        try await session.startHungReload(on: server)
        try await session.runScript("window.__GARCON_NATIVE__.appearance.setBackgroundColor('#000000')")
        try await eventually { session.background.isEqual(UIColor(red: 0, green: 0, blue: 0, alpha: 1)) }
        let pending = try XCTUnwrap(session.pendingNavigation)
        session.webView(session.webView, didFailProvisionalNavigation: pending,
                        withError: NSError(domain: NSURLErrorDomain, code: NSURLErrorTimedOut))
        let route = try XCTUnwrap(CanonicalURL.parse(server.base + "hung"))
        let liveTarget = RestoredScene(deployment: deployment, url: route)
        XCTAssertEqual(chooser.model.status, .failed(liveTarget, "Unable to load the server."))
        _ = chooser.performAction?(.retry)
        XCTAssertTrue(controller.chooserVisible)
        XCTAssertEqual(chooser.model.status, .connecting(liveTarget))
        XCTAssertTrue(chooser.model.canCancel)
        XCTAssertEqual(session.requestedURL?.text, server.base + "hung")
        _ = chooser.performAction?(.cancel)
        XCTAssertEqual(chooser.model.status, .selection)
        XCTAssertTrue(session.canInteract)
        XCTAssertEqual(session.background, UIColor(red: 0, green: 0, blue: 0, alpha: 1))

        let other = try await startServer()
        other.rejectRoot = true
        controller.chooseInPlace()
        let otherDeployment = try Deployment.parse(other.base)
        let otherTarget = RestoredScene(deployment: otherDeployment, url: otherDeployment.url)
        _ = chooser.performAction?(.connect(url: other.base, name: ""))
        try await eventually { chooser.model.status == .failed(otherTarget, "The server returned HTTP 502.") }
        _ = chooser.performAction?(.cancel)
        XCTAssertTrue(controller.live === session)
        XCTAssertTrue(session.canInteract)
        XCTAssertEqual(session.document, 1)
        other.rejectRoot = false
        controller.chooseInPlace()
        _ = chooser.performAction?(.connect(url: other.base, name: ""))
        try await eventually { controller.live?.deployment.url.text == other.base }
        XCTAssertTrue(session.isRetired)
        XCTAssertFalse(controller.chooserVisible)
        let promoted = try XCTUnwrap(controller.live)
        controller.closeLastWindow()
        XCTAssertTrue(promoted.isRetired)
        XCTAssertNil(store.scene("test"))
        XCTAssertTrue(session.isRetired)
        XCTAssertFalse(chooser.model.canCancel)
    }

    @MainActor
    func testBackgroundSavesRouteWhileWebKitIsLoading() async throws {
        let server = try await startServer()
        let store = try SelectionStore(file: temporaryStoreFile())
        let deployment = try Deployment.parse(server.base)
        let committed = try XCTUnwrap(CanonicalURL.parse(server.base + "committed"))
        try store.saveScene("test", deployment: deployment, url: committed)
        let fixture = try sceneFixture(store: store, id: "test")
        let controller = fixture.controller
        let windowScene = try XCTUnwrap(keyWindow().windowScene)
        let window = GarconWindow(windowScene: windowScene)
        window.rootViewController = controller
        let delegate = SceneDelegate()
        delegate.window = window
        defer {
            delegate.window = nil
            window.rootViewController = nil
        }
        controller.connect(.restore)
        try await eventually { controller.live?.canInteract == true && controller.live?.webView.isLoading == true }
        let session = try XCTUnwrap(controller.live)
        try await session.runScript("history.replaceState(null, '', '/allowed/background')")
        try await eventually { session.currentURL?.text == server.base + "background" }
        XCTAssertTrue(session.webView.isLoading)
        XCTAssertEqual(store.restoreScene("test")?.url, committed)
        delegate.sceneDidEnterBackground(windowScene)
        XCTAssertEqual(store.restoreScene("test")?.url.text, server.base + "background")
    }

    @MainActor
    func testRenamingOpenServerUpdatesSavedRoute() async throws {
        let server = try await startServer()
        let store = try SelectionStore(file: temporaryStoreFile())
        let deployment = try Deployment.parse(server.base)
        try store.select(deployment, name: "Work")
        try store.saveScene("test", deployment: deployment, url: deployment.url)
        let fixture = try sceneFixture(store: store, id: "test")
        fixture.controller.connect(.restore)
        try await eventually { fixture.controller.live?.canInteract == true }
        let session = try XCTUnwrap(fixture.controller.live)
        fixture.controller.chooseInPlace()
        _ = fixture.chooser.performAction?(.edit(original: server.base, url: server.base, name: "Renamed"))
        _ = fixture.chooser.performAction?(.cancel)
        XCTAssertEqual(store.scene("test")?.name, "Renamed")
        XCTAssertEqual(session.document, 1)
        XCTAssertTrue(fixture.controller.live === session)
        XCTAssertNil(session.pendingNavigation)
        XCTAssertTrue(session.canInteract)
    }

    @MainActor
    func testFailedRowSurvivesRemovalFromAnotherChooser() async throws {
        let server = try await startServer()
        server.rejectRoot = true
        let store = try SelectionStore(file: temporaryStoreFile())
        let fixture = try sceneFixture(store: store, id: "failed-active")
        let controller = fixture.controller
        let chooser = fixture.chooser
        let other = SceneController(app: fixture.app, id: "failed-other")
        other.connect(.chooser(originSceneId: nil))
        defer { other.disconnect() }
        controller.connect(.chooser(originSceneId: nil))
        let otherChooser = other.chooser
        let deployment = try Deployment.parse(server.base)
        let target = RestoredScene(deployment: deployment, url: deployment.url)
        _ = chooser.performAction?(.connect(url: server.base, name: "Work"))
        try await eventually { chooser.model.status == .failed(target, "The server returned HTTP 502.") }
        _ = otherChooser.performAction?(.remove(server.base))
        XCTAssertEqual(chooser.model.status, .failed(target, "The server returned HTTP 502."))
        XCTAssertEqual(chooser.model.servers.map(\.url), [server.base])
        _ = chooser.performAction?(.retry)
        XCTAssertEqual(chooser.model.status, .connecting(target))
        _ = chooser.performAction?(.cancel)
        XCTAssertEqual(chooser.model.status, .selection)
        XCTAssertTrue(chooser.model.servers.isEmpty)
    }

    @MainActor
    func testLocalRemoveAndEditClearFailedAttempt() async throws {
        let server = try await startServer()
        server.rejectRoot = true
        let file = try temporaryStoreFile()
        let store = try SelectionStore(file: file)
        let deployment = try Deployment.parse(server.base)
        try store.saveScene("local-edit", deployment: deployment, url: deployment.url)
        try store.saveScene("other", deployment: deployment, url: deployment.url)
        let fixture = try sceneFixture(store: store, id: "local-edit")
        let controller = fixture.controller
        let chooser = fixture.chooser
        controller.connect(.chooser(originSceneId: nil))
        let target = RestoredScene(deployment: deployment, url: deployment.url)
        _ = chooser.performAction?(.connect(url: server.base, name: "Work"))
        try await eventually { chooser.model.status == .failed(target, "The server returned HTTP 502.") }
        _ = chooser.performAction?(.remove(server.base))
        XCTAssertEqual(chooser.model.status, .selection)
        XCTAssertTrue(chooser.model.servers.isEmpty)
        let removed = try SelectionStore(file: file)
        XCTAssertNil(removed.scene("local-edit"))
        XCTAssertNotNil(removed.scene("other"))
        _ = chooser.performAction?(.retry)
        XCTAssertEqual(chooser.model.status, .selection)
        try store.saveScene("local-edit", deployment: deployment, url: deployment.url)
        _ = chooser.performAction?(.connect(url: server.base, name: "Work"))
        try await eventually { chooser.model.status == .failed(target, "The server returned HTTP 502.") }
        _ = chooser.performAction?(.edit(original: server.base, url: "https://edited.test/", name: "Edited"))
        XCTAssertEqual(chooser.model.status, .selection)
        XCTAssertEqual(chooser.model.servers.map(\.url), ["https://edited.test/"])
        XCTAssertEqual(chooser.model.servers.first?.name, "Edited")
        let edited = try SelectionStore(file: file)
        XCTAssertNil(edited.scene("local-edit"))
        XCTAssertNotNil(edited.scene("other"))
        _ = chooser.performAction?(.retry)
        XCTAssertEqual(chooser.model.status, .selection)
        XCTAssertNil(controller.live)
    }

    @MainActor
    func testEscapeDismissesChooser() async throws {
        let server = try await startServer()
        let store = try SelectionStore(file: temporaryStoreFile())
        let deployment = try Deployment.parse(server.base)
        try store.select(deployment, name: "Work")
        try store.saveScene("test", deployment: deployment, url: deployment.url)
        let fixture = try sceneFixture(store: store, id: "test")
        let controller = fixture.controller
        controller.connect(.restore)
        try await eventually { controller.live?.canInteract == true }
        controller.chooseInPlace()
        let escape = try XCTUnwrap(controller.keyCommands?.first { $0.input == UIKeyCommand.inputEscape })
        _ = controller.perform(escape.action, with: nil)
        XCTAssertEqual(fixture.chooser.model.status, .selection)
        XCTAssertFalse(controller.chooserVisible)
    }

    @MainActor
    func testServerSwitchReleasesRetiredSession() async throws {
        let first = try await startServer()
        let second = try await startServer()
        let store = try SelectionStore(file: temporaryStoreFile())
        let fixture = try sceneFixture(store: store, id: "test")
        let controller = fixture.controller
        let chooser = fixture.chooser
        controller.connect(.chooser(originSceneId: nil))
        _ = chooser.performAction?(.connect(url: first.base, name: ""))
        try await eventually { controller.live?.canInteract == true }
        let isReleased = { [weak session = controller.live, weak view = controller.live?.webView] in
            session == nil && view == nil
        }
        XCTAssertFalse(isReleased())
        controller.chooseInPlace()
        _ = chooser.performAction?(.connect(url: second.base, name: ""))
        try await eventually { controller.live?.deployment.url.text == second.base }
        try await eventually("Retired session release") { isReleased() }
    }

    @MainActor
    func testLostLiveRetryCanStartFreshCandidate() async throws {
        let server = try await startServer()
        let store = try SelectionStore(file: temporaryStoreFile())
        let fixture = try sceneFixture(store: store, id: "retry")
        let controller = fixture.controller
        let chooser = fixture.chooser
        controller.connect(.restore)
        _ = chooser.performAction?(.connect(url: server.base, name: ""))
        try await eventually { controller.live?.webView.isLoading == false }
        let live = try XCTUnwrap(controller.live)
        try await live.startHungReload(on: server)
        let pending = try XCTUnwrap(live.pendingNavigation)
        live.webView(live.webView, didFailProvisionalNavigation: pending,
                     withError: NSError(domain: NSURLErrorDomain, code: NSURLErrorTimedOut))
        _ = chooser.performAction?(.retry)
        try await eventually { server.requests.filter { $0 == "/allowed/hung" }.count >= 2 }
        let deployment = try Deployment.parse(server.base)
        let route = try XCTUnwrap(CanonicalURL.parse(server.base + "hung"))
        let target = RestoredScene(deployment: deployment, url: route)
        XCTAssertEqual(chooser.model.status, .connecting(target))
        live.webViewWebContentProcessDidTerminate(live.webView)
        XCTAssertTrue(live.isLoading)
        live.webViewWebContentProcessDidTerminate(live.webView)
        XCTAssertTrue(live.isRetired)
        XCTAssertNil(controller.live)
        XCTAssertEqual(chooser.model.status, .failed(target, "Unable to load the server."))
        server.hang = false
        _ = chooser.performAction?(.retry)
        XCTAssertEqual(chooser.model.status, .connecting(target))
        try await eventually { controller.live?.canInteract == true }
        XCTAssertFalse(controller.live === live)
        XCTAssertEqual(controller.live?.lastCommitted?.text, server.base + "hung")
        XCTAssertFalse(controller.chooserVisible)
    }

    @MainActor
    func testSupersededReloadAndRapidTermination() async throws {
        let server = try await startServer()
        let fixture = try SessionFixture(server)
        let session = fixture.session
        defer { session.retire() }
        try await fixture.waitForDocument()
        session.reload()
        let old = try XCTUnwrap(session.pendingNavigation)
        session.reload()
        let current = try XCTUnwrap(session.pendingNavigation)
        session.webView(session.webView, didFailProvisionalNavigation: old,
                        withError: NSError(domain: NSURLErrorDomain, code: NSURLErrorTimedOut))
        session.webView(session.webView, didCommit: old)
        XCTAssertTrue(session.pendingNavigation === current)
        XCTAssertEqual(session.document, 1)
        XCTAssertNil(fixture.failure)
        try await fixture.waitForDocument(2)
        fixture.terminate(at: 1)
        try await fixture.waitForDocument(3)
        fixture.terminate(at: 17)
        try await fixture.waitForDocument(4)
        fixture.terminate(at: 30)
        XCTAssertTrue(fixture.lost)
        XCTAssertNil(session.pendingNavigation)
    }
}
