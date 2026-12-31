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
        _ = try await webView.evaluateJavaScript(script + "\n;true")
    }
}

final class BrowserSessionTests: XCTestCase {
    override func setUp() async throws {
        try await super.setUp()
        try await TestSupport.warmUpWebKit()
    }

    @MainActor
    func testConnectBridgeFramesAppearanceAndRetirement() async throws {
        let server = try LoopbackServer()
        defer { server.stop() }
        try await server.start()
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
        var red: CGFloat = 0
        var green: CGFloat = 0
        var blue: CGFloat = 0
        XCTAssertTrue(session.background.getRed(&red, green: &green, blue: &blue, alpha: nil))
        XCTAssertEqual(red * 255, 18, accuracy: 0.01)
        XCTAssertEqual(green * 255, 52, accuracy: 0.01)
        XCTAssertEqual(blue * 255, 86, accuracy: 0.01)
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
    func testRedirectsAndHTTPFailures() async throws {
        let server = try LoopbackServer()
        defer { server.stop() }
        try await server.start()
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
    func testTimeoutAndRefusal() async throws {
        let server = try LoopbackServer()
        defer { server.stop() }
        try await server.start()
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
        let server = try LoopbackServer()
        defer { server.stop() }
        try await server.start()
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
            let server = try LoopbackServer()
            defer { server.stop() }
            try await server.start()
            let fixture = try SessionFixture(server)
            let session = fixture.session
            defer { session.retire() }
            try await fixture.waitForDocument()
            try await session.runScript("history.replaceState(null, '', '/allowed/hung')")
            try await eventually { session.lastCommitted?.text == server.base + "hung" }
            session.reload()
            try await eventually { server.requests.contains("/allowed/hung") }
            try await session.runScript(script)
            try await eventually { session.canInteract && fixture.actions == expected && fixture.external == external }
            XCTAssertFalse(session.isLoading, script)
            XCTAssertEqual(fixture.external, external, script)
            XCTAssertNil(fixture.failure, script)
            XCTAssertTrue(session.canInteract, script)
            XCTAssertEqual(fixture.actions, expected, script)
        }
    }

    @MainActor
    func testReloadRedirectOutsideMountFailsBeforeDeadline() async throws {
        let server = try LoopbackServer()
        defer { server.stop() }
        try await server.start()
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
        let server = try LoopbackServer()
        defer { server.stop() }
        try await server.start()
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
            let server = try LoopbackServer()
            defer { server.stop() }
            try await server.start()
            let fixture = try SessionFixture(server)
            let session = fixture.session
            defer { session.retire() }
            try await fixture.waitForDocument()
            try await fixture.session.runScript("history.replaceState(null, '', '/allowed/hung')")
            try await eventually { session.lastCommitted?.text == server.base + "hung" }
            session.reload()
            try await eventually { server.requests.contains("/allowed/hung") }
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
        let server = try LoopbackServer()
        defer { server.stop() }
        try await server.start()
        let fixture = try SessionFixture(server)
        let session = fixture.session
        defer { session.retire() }
        try await fixture.waitForDocument()
        session.webView.configuration.preferences.javaScriptCanOpenWindowsAutomatically = true
        try await fixture.session.runScript("document.getElementById('fragment').click()")
        try await eventually { session.lastCommitted?.text == server.base + "#details" }
        XCTAssertEqual(session.document, 1)
        XCTAssertTrue(session.canInteract)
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
        let server = try LoopbackServer()
        defer { server.stop() }
        try await server.start()
        let dir = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: dir) }
        let store = try SelectionStore(file: dir.appendingPathComponent("servers.json"))
        let deployment = try Deployment.parse(server.base)
        try store.select(deployment, name: "Work")
        try store.saveScene("test", deployment: deployment, url: deployment.url, name: "Work")
        let app = AppDelegate()
        app.loadStore { store }
        let controller = try mountScene(app, id: "test")
        defer {
            controller.disconnect()
            controller.view.removeFromSuperview()
        }
        controller.connect(.restore)
        try await eventually { controller.live?.canInteract == true }
        let session = try XCTUnwrap(controller.live)
        let chooser = try XCTUnwrap(controller.children.first as? ChooserViewController)
        try await eventually { !session.webView.isLoading }
        try await session.runScript("window.__GARCON_NATIVE__.keyboard.setSteerShortcutActive(true)")
        try await eventually { session.steerActive }
        controller.chooseInPlace()
        try await session.runScript("""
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
        XCTAssertFalse(session.steerActive)
        let pointer = session.webView.pointer
        XCTAssertFalse(pointer.intercepts(CGPoint(x: 10, y: 10), in: controller.view.bounds, zoom: 1, minimumZoom: 1))
        XCTAssertTrue(pointer.intercepts(CGPoint(x: 40, y: 40), in: controller.view.bounds, zoom: 1, minimumZoom: 1))
        XCTAssertTrue(session.background.isEqual(UIColor(red: 0, green: 1, blue: 0, alpha: 1)))
        XCTAssertEqual(store.restoreURL("test"), deployment.url)
        controller.beginClose()
        XCTAssertNil(store.scene("test"))
        controller.rollbackClose()
        XCTAssertEqual(store.restoreURL("test"), deployment.url)
        controller.chooseInPlace()
        _ = chooser.performAction?(.connect(url: String(server.base.dropLast()), name: "Work"))
        XCTAssertEqual(session.document, 1)
        XCTAssertTrue(controller.live === session)
        XCTAssertTrue(session.canInteract)
        XCTAssertFalse(controller.chooserVisible)
        try await eventually { !session.webView.isLoading }
        try await session.runScript("history.replaceState(null, '', '/allowed/hung')")
        try await eventually { session.lastCommitted?.text == server.base + "hung" }
        session.reload()
        try await eventually { server.requests.contains("/allowed/hung") }
        try await session.runScript("window.__GARCON_NATIVE__.appearance.setBackgroundColor('#000000')")
        try await eventually { session.background.isEqual(UIColor(red: 0, green: 0, blue: 0, alpha: 1)) }
        let pending = try XCTUnwrap(session.pendingNavigation)
        session.webView(session.webView, didFailProvisionalNavigation: pending,
                        withError: NSError(domain: NSURLErrorDomain, code: NSURLErrorTimedOut))
        let liveTarget = ChooserServer(url: server.base, name: "Work")
        XCTAssertEqual(chooser.model.status, .failed(liveTarget, "Unable to load the server."))
        _ = chooser.performAction?(.retry)
        XCTAssertTrue(controller.chooserVisible)
        XCTAssertEqual(chooser.model.status, .connecting(liveTarget))
        XCTAssertTrue(chooser.model.canCancel)
        XCTAssertEqual(session.requestedURL?.text, server.base + "hung")
        _ = chooser.performAction?(.cancel)
        XCTAssertTrue(session.canInteract)
        XCTAssertTrue(session.background.isEqual(UIColor(red: 0, green: 0, blue: 0, alpha: 1)))

        let other = try LoopbackServer()
        defer { other.stop() }
        try await other.start()
        other.rejectRoot = true
        controller.chooseInPlace()
        let otherTarget = ChooserServer(url: other.base, name: "")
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
    func testRenamingOpenServerUpdatesSavedRoute() async throws {
        let server = try LoopbackServer()
        defer { server.stop() }
        try await server.start()
        let dir = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: dir) }
        let store = try SelectionStore(file: dir.appendingPathComponent("servers.json"))
        let deployment = try Deployment.parse(server.base)
        try store.select(deployment, name: "Work")
        try store.saveScene("test", deployment: deployment, url: deployment.url, name: "Work")
        let app = AppDelegate()
        app.loadStore { store }
        let controller = try mountScene(app, id: "test")
        defer {
            controller.disconnect()
            controller.view.removeFromSuperview()
        }
        controller.connect(.restore)
        try await eventually { controller.live?.canInteract == true }
        let session = try XCTUnwrap(controller.live)
        let chooser = try XCTUnwrap(controller.children.first as? ChooserViewController)
        controller.chooseInPlace()
        _ = chooser.performAction?(.edit(original: server.base, url: server.base, name: "Renamed"))
        _ = chooser.performAction?(.cancel)
        XCTAssertEqual(store.scene("test")?.name, "Renamed")
        XCTAssertEqual(store.names[server.base], "Renamed")
        XCTAssertEqual(session.document, 1)
    }

    @MainActor
    func testActiveRowSurvivesRemovalFromAnotherChooser() async throws {
        let server = try LoopbackServer()
        defer { server.stop() }
        try await server.start()
        server.hang = true
        let dir = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: dir) }
        let app = AppDelegate()
        app.loadStore { try SelectionStore(file: dir.appendingPathComponent("servers.json")) }
        let controller = try mountScene(app, id: "active")
        let other = SceneController(app: app, id: "other")
        other.connect(.chooser(originSceneId: nil))
        defer {
            other.disconnect()
            controller.disconnect()
            controller.view.removeFromSuperview()
        }
        controller.connect(.chooser(originSceneId: nil))
        let chooser = try XCTUnwrap(controller.children.first as? ChooserViewController)
        let otherChooser = try XCTUnwrap(other.children.first as? ChooserViewController)
        _ = chooser.performAction?(.connect(url: server.base, name: "Work"))
        XCTAssertTrue(chooser.model.status.isConnecting)
        _ = otherChooser.performAction?(.remove(server.base))
        XCTAssertTrue(app.store?.recents.isEmpty == true)
        XCTAssertEqual(chooser.model.servers.map(\.url), [server.base])
        _ = chooser.performAction?(.cancel)
        XCTAssertEqual(chooser.model.status, .selection)
        XCTAssertTrue(chooser.model.servers.isEmpty)
    }

    @MainActor
    func testFailedRowSurvivesRemovalFromAnotherChooser() async throws {
        let server = try LoopbackServer()
        defer { server.stop() }
        try await server.start()
        server.rejectRoot = true
        let dir = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: dir) }
        let app = AppDelegate()
        app.loadStore { try SelectionStore(file: dir.appendingPathComponent("servers.json")) }
        let controller = try mountScene(app, id: "failed-active")
        let other = SceneController(app: app, id: "failed-other")
        other.connect(.chooser(originSceneId: nil))
        defer {
            other.disconnect()
            controller.disconnect()
            controller.view.removeFromSuperview()
        }
        controller.connect(.chooser(originSceneId: nil))
        let chooser = try XCTUnwrap(controller.children.first as? ChooserViewController)
        let otherChooser = try XCTUnwrap(other.children.first as? ChooserViewController)
        let target = ChooserServer(url: server.base, name: "Work")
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
        let server = try LoopbackServer()
        defer { server.stop() }
        try await server.start()
        server.rejectRoot = true
        let dir = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: dir) }
        let file = dir.appendingPathComponent("servers.json")
        let store = try SelectionStore(file: file)
        let deployment = try Deployment.parse(server.base)
        try store.saveScene("local-edit", deployment: deployment, url: deployment.url, name: "Work")
        try store.saveScene("other", deployment: deployment, url: deployment.url, name: "Work")
        let app = AppDelegate()
        app.loadStore { store }
        let controller = try mountScene(app, id: "local-edit")
        defer {
            controller.disconnect()
            controller.view.removeFromSuperview()
        }
        controller.connect(.chooser(originSceneId: nil))
        let chooser = try XCTUnwrap(controller.children.first as? ChooserViewController)
        let target = ChooserServer(url: server.base, name: "Work")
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
        try store.saveScene("local-edit", deployment: deployment, url: deployment.url, name: "Work")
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
    func testChooserEditPreservesRowsWithoutConnecting() async throws {
        let dir = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: dir) }
        let store = try SelectionStore(file: dir.appendingPathComponent("servers.json"))
        let first = try Deployment.parse("https://first.test/")
        let second = try Deployment.parse("https://second.test/")
        try store.select(first, name: "First")
        try store.select(second, name: "Second")
        let app = AppDelegate()
        app.loadStore { store }
        let controller = try mountScene(app, id: "edit")
        defer {
            controller.disconnect()
            controller.view.removeFromSuperview()
        }
        controller.connect(.chooser(originSceneId: nil))
        let chooser = try XCTUnwrap(controller.children.first as? ChooserViewController)
        _ = chooser.performAction?(.edit(original: first.url.text, url: "https://edited.test/work/", name: "Edited"))
        XCTAssertEqual(store.recents, [second.url.text, "https://edited.test/work/"])
        XCTAssertEqual(chooser.model.servers.map(\.url), store.recents)
        XCTAssertEqual(chooser.model.servers.last?.name, "Edited")
        XCTAssertEqual(chooser.model.status, .selection)
        XCTAssertNil(controller.live)
    }

    @MainActor
    func testLostLiveRetryCanStartFreshCandidate() async throws {
        let server = try LoopbackServer()
        defer { server.stop() }
        try await server.start()
        let dir = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: dir) }
        let app = AppDelegate()
        app.loadStore { try SelectionStore(file: dir.appendingPathComponent("servers.json")) }
        let controller = try mountScene(app, id: "retry")
        defer {
            controller.disconnect()
            controller.view.removeFromSuperview()
        }
        controller.connect(.restore)
        let chooser = try XCTUnwrap(controller.children.first as? ChooserViewController)
        _ = chooser.performAction?(.connect(url: server.base, name: ""))
        try await eventually { controller.live?.webView.isLoading == false }
        let live = try XCTUnwrap(controller.live)
        try await live.runScript("history.replaceState(null, '', '/allowed/hung')")
        try await eventually { live.lastCommitted?.text == server.base + "hung" }
        live.reload()
        try await eventually { server.requests.contains("/allowed/hung") }
        let pending = try XCTUnwrap(live.pendingNavigation)
        live.webView(live.webView, didFailProvisionalNavigation: pending,
                     withError: NSError(domain: NSURLErrorDomain, code: NSURLErrorTimedOut))
        _ = chooser.performAction?(.retry)
        try await eventually { server.requests.filter { $0 == "/allowed/hung" }.count >= 2 }
        let target = ChooserServer(url: server.base, name: "")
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
        let server = try LoopbackServer()
        defer { server.stop() }
        try await server.start()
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
        XCTAssertTrue(session.pendingNavigation === current)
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
