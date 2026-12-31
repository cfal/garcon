import UIKit
import WebKit

@MainActor
final class BrowserSession: NSObject, WKNavigationDelegate, WKUIDelegate {
    enum Event {
        case committed, routeChanged, inputChanged, backgroundChanged
        case chooser, reload, close, external(URL)
        case failed(String), lost
    }

    private enum Load { case connect, reload, recovery, page }

    let deployment: Deployment
    let webView: GarconWebView
    var onEvent: ((BrowserSession, Event) -> Void)?
    private(set) var isRetired = false
    private(set) var document = 0
    private(set) var lastCommitted: CanonicalURL?
    private(set) var pendingNavigation: WKNavigation?
    private(set) var requestedURL: CanonicalURL?
    private(set) var background = ChooserTheme.background
    private(set) var isLive = false
    private let finishedNavigations = NSHashTable<WKNavigation>(options: [.weakMemory, .objectPointerPersonality])
    private var committedNavigation: WKNavigation?
    private var load: Load?
    private var generation = 0
    private var denial: String?
    private var queuedColor: [UInt8]?
    private var desiredSteer = false
    private var lastTermination: TimeInterval?
    private var deadline: Task<Void, Never>?
    private let timeout: Duration
    private let clock: () -> TimeInterval
    private let bridge: BridgeScript
    private var installedHardware: Bool
    private let keyboard = KeyboardMonitor()
    private var environment: KeyboardMonitor.Environment?
    private var observation: NSKeyValueObservation?
    private var popup: String?

    var isLoading: Bool { load != nil }
    var canInteract: Bool { isLive && !isRetired && !isLoading && lastCommitted != nil && currentURL != nil }
    var steerActive: Bool {
        canInteract && desiredSteer && !Self.hasComposition(in: webView)
    }

    private static func hasComposition(in view: UIView) -> Bool {
        if view.isFirstResponder, let input = view as? UITextInput {
            return input.markedTextRange != nil
        }
        for child in view.subviews where hasComposition(in: child) { return true }
        return false
    }

    var currentURL: CanonicalURL? {
        guard let text = webView.url?.absoluteString, let url = CanonicalURL.parse(text),
              deployment.allows(url) else { return nil }
        return url
    }

    init(deployment: Deployment, timeout: Duration = .seconds(10),
         clock: @escaping () -> TimeInterval = { MonotonicClock.seconds() }) throws {
        self.deployment = deployment
        self.timeout = timeout
        self.clock = clock
        let script = try BridgeScript()
        let hardware = KeyboardMonitor.hardware
        bridge = script
        installedHardware = hardware
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .default()
        configuration.allowsInlineMediaPlayback = true
        configuration.allowsPictureInPictureMediaPlayback = true
        configuration.mediaTypesRequiringUserActionForPlayback = []
        configuration.preferences.isElementFullscreenEnabled = true
        configuration.preferences.javaScriptCanOpenWindowsAutomatically = false
        let proxy = BridgeProxy()
        let controller = configuration.userContentController
        for name in BridgeMessage.handlers { controller.add(proxy, name: name) }
        try script.install(in: controller, hardware: hardware)
        webView = GarconWebView(frame: .zero, configuration: configuration)
        super.init()
        proxy.session = self
        webView.navigationDelegate = self
        webView.uiDelegate = self
        webView.allowsBackForwardNavigationGestures = false
        webView.isOpaque = false
        webView.scrollView.bounces = true
        #if DEBUG
        webView.isInspectable = true
        #endif
        applyBackground(nil)
        _ = webView.inputAssistantItem
        keyboard.start(self)
        observation = webView.observe(\.url) { [weak self] _, _ in
            DispatchQueue.main.async { [weak self] in self?.snapshot() }
        }
    }

    func snapshot() {
        guard canInteract, !webView.isLoading, let url = currentURL, lastCommitted != url else { return }
        lastCommitted = url
        onEvent?(self, .routeChanged)
    }

    func setLive(_ active: Bool) {
        guard !isRetired else { return }
        isLive = active
        if active { publishEnvironment() } else { resetInput() }
        onEvent?(self, .inputChanged)
    }

    func resetInput() {
        webView.pointer.clearSuppression()
        (webView.window as? GarconWindow)?.resetInput()
    }

    func retire() {
        guard !isRetired else { return }
        isRetired = true
        isLive = false
        generation += 1
        deadline?.cancel()
        observation?.invalidate()
        observation = nil
        keyboard.stop()
        onEvent = nil
        webView.navigationDelegate = nil
        webView.uiDelegate = nil
        let controller = webView.configuration.userContentController
        for name in BridgeMessage.handlers { controller.removeScriptMessageHandler(forName: name) }
        controller.removeAllUserScripts()
        webView.stopLoading()
        webView.removeFromSuperview()
    }

    func connect(to target: CanonicalURL) {
        guard !isRetired, lastCommitted == nil else { return }
        start(target, as: .connect)
    }

    func reload(target: CanonicalURL? = nil) {
        guard !isRetired, let fallback = lastCommitted else { return }
        start(target ?? (isLoading ? fallback : currentURL ?? fallback), as: .reload)
    }

    func cancelReload() {
        guard load == .reload else { return }
        clearLoad()
        webView.stopLoading()
        onEvent?(self, .inputChanged)
    }

    private func start(_ target: CanonicalURL, as kind: Load) {
        clearLoad()
        requestedURL = target
        load = kind
        resetInput()
        onEvent?(self, .inputChanged)
        guard deployment.allows(target), let url = URL(string: target.text), url.absoluteString == target.text else {
            fail("Unable to load the server.")
            return
        }
        if kind == .reload, webView.url == url {
            pendingNavigation = webView.reload()
        } else {
            pendingNavigation = webView.load(URLRequest(url: url))
        }
        guard pendingNavigation != nil else {
            fail("Unable to load the server.")
            return
        }
        armDeadline()
    }

    private func armDeadline() {
        let ticket = generation
        deadline = Task { [weak self, timeout] in
            do { try await Task.sleep(for: timeout) } catch { return }
            guard let self, !isRetired, generation == ticket, isLoading else { return }
            fail("The server did not respond in time.")
        }
    }

    private func clearLoad() {
        generation += 1
        deadline?.cancel()
        deadline = nil
        if let pendingNavigation { finishedNavigations.add(pendingNavigation) }
        pendingNavigation = nil
        load = nil
        requestedURL = nil
        queuedColor = nil
        denial = nil
    }

    private func fail(_ reason: String) {
        guard !isRetired, let kind = load else { return }
        clearLoad()
        webView.stopLoading()
        onEvent?(self, .inputChanged)
        switch kind {
        case .connect, .reload: onEvent?(self, .failed(reason))
        case .recovery: onEvent?(self, .lost)
        case .page: break
        }
    }

    private func deferred(_ action: @escaping @MainActor (BrowserSession) -> Void) {
        let ticket = generation
        DispatchQueue.main.async { [weak self] in
            guard let self, !isRetired, generation == ticket else { return }
            action(self)
        }
    }

    private func reject(_ message: String) {
        guard isLoading else { return }
        denial = message
        deferred { $0.fail(message) }
    }

    private func applyBackground(_ rgb: [UInt8]?) {
        if let rgb {
            background = UIColor(red: CGFloat(rgb[0]) / 255, green: CGFloat(rgb[1]) / 255,
                                 blue: CGFloat(rgb[2]) / 255, alpha: 1)
        } else {
            background = ChooserTheme.background
        }
        webView.backgroundColor = background
        webView.underPageBackgroundColor = background
        onEvent?(self, .backgroundChanged)
    }

    func receive(_ message: WKScriptMessage) {
        guard !isRetired, message.webView === webView,
              let event = BridgeMessage.parse(message, deployment: deployment) else { return }
        guard lastCommitted != nil else {
            if case .background(let color) = event, load == .connect { queuedColor = color }
            return
        }
        switch event {
        case .background(let color): applyBackground(color)
        case .close:
            if canInteract && UIApplication.shared.supportsMultipleScenes {
                deferred { if $0.canInteract { $0.onEvent?($0, .close) } }
            }
        case .environment: publishEnvironment(force: true)
        case .steer(let active):
            desiredSteer = active
            onEvent?(self, .inputChanged)
        case .pointer(let update):
            if case .suppress = update, !canInteract { return }
            webView.pointer.apply(update)
        }
    }

    func publishEnvironment(force: Bool = false) {
        guard !isRetired else { return }
        let hardware = KeyboardMonitor.hardware
        if hardware != installedHardware {
            do {
                try bridge.install(in: webView.configuration.userContentController, hardware: hardware)
                installedHardware = hardware
            } catch { return }
        }
        let next = KeyboardMonitor.Environment(hardware: hardware, height: keyboard.height)
        guard canInteract, force || environment != next else { return }
        environment = next
        dispatch("garcon-native-keyboard-env", ["hardwareConnected": hardware, "softwareHeight": next.height])
    }

    private func dispatch(_ name: String, _ detail: [String: Any]) {
        guard canInteract, let data = try? JSONSerialization.data(withJSONObject: detail) else { return }
        let json = String(decoding: data, as: UTF8.self)
        webView.evaluateJavaScript("window.dispatchEvent(new CustomEvent('\(name)', {detail: \(json)}))", completionHandler: nil)
    }

    func steer() {
        guard steerActive else { return }
        dispatch("garcon-native-key", ["action": "steer-or-submit"])
    }

    func secondary(at point: CGPoint, flags: UIKeyModifierFlags) -> Bool {
        let scroll = webView.scrollView
        guard canInteract, webView.pointer.intercepts(point, in: webView.bounds, zoom: scroll.zoomScale,
                                                    minimumZoom: scroll.minimumZoomScale) else { return false }
        dispatch("garcon-native-contextmenu", [
            "x": point.x, "y": point.y, "ctrlKey": flags.contains(.control),
            "altKey": flags.contains(.alternate), "shiftKey": flags.contains(.shift),
            "metaKey": flags.contains(.command)
        ])
        return true
    }

    private func trustedSource(_ action: WKNavigationAction) -> Bool {
        guard action.sourceFrame.isMainFrame, let text = action.sourceFrame.request.url?.absoluteString,
              let url = CanonicalURL.parse(text) else { return false }
        return deployment.allows(url)
    }

    private func openNewWindow(_ action: WKNavigationAction) {
        guard canInteract, trustedSource(action), action.request.httpMethod == "GET",
              !action.shouldPerformDownload, let url = action.request.url,
              let target = CanonicalURL.parse(url.absoluteString), popup != target.text else { return }
        popup = target.text
        DispatchQueue.main.async { [weak self] in self?.popup = nil }
        deferred { session in
            guard session.canInteract, let source = session.currentURL else { return }
            if session.deployment.allows(target) {
                if target != source, target.text.prefix(while: { $0 != "#" }) == source.text.prefix(while: { $0 != "#" }) {
                    session.webView.callAsyncJavaScript("location.assign(target)", arguments: ["target": target.text],
                                                        in: nil, in: .page, completionHandler: nil)
                } else {
                    session.start(target, as: .page)
                }
            } else if ExternalLinkPolicy.allows(target, from: source, deployment: session.deployment) {
                session.onEvent?(session, .external(url))
            }
        }
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
                 decisionHandler: @escaping @MainActor @Sendable (WKNavigationActionPolicy) -> Void) {
        guard webView === self.webView, !isRetired, let url = action.request.url else {
            return decisionHandler(.cancel)
        }
        if isLoading && url.scheme == "garcon-host" { return decisionHandler(.cancel) }
        if action.shouldPerformDownload {
            decisionHandler(.cancel)
            if action.targetFrame?.isMainFrame == true, load == .connect || load == .reload {
                denial = "Unable to load the server."
            }
            return
        }
        let text = url.absoluteString
        guard let frame = action.targetFrame else {
            decisionHandler(.cancel)
            openNewWindow(action)
            return
        }
        let destination = NavigationPolicy.Destination(text)
        let redirect = frame.isMainFrame && isLoading
            && (action.navigationType == .other || action.navigationType == .reload)
            && requestedURL.map { $0.text != text } == true
        let decision = NavigationPolicy.decide(destination, deployment: deployment, mainFrame: frame.isMainFrame,
            method: action.request.httpMethod ?? "", redirect: redirect, gesture: action.navigationType == .linkActivated)
        decisionHandler(decision == .allow ? .allow : .cancel)
        switch decision {
        case .allow:
            if frame.isMainFrame, case .page(let target) = destination { requestedURL = target }
        case .deny:
            if redirect { denial = "Server redirected outside its mount." }
        case .ready: break
        case .chooser, .reload, .prompt:
            guard trustedSource(action), canInteract else { return }
            deferred { session in
                guard session.canInteract else { return }
                switch decision {
                case .chooser: session.onEvent?(session, .chooser)
                case .reload: session.onEvent?(session, .reload)
                case .prompt:
                    session.onEvent?(session, .external(url))
                default: break
                }
            }
        }
    }

    func webView(_ webView: WKWebView, decidePolicyFor response: WKNavigationResponse,
                 decisionHandler: @escaping @MainActor @Sendable (WKNavigationResponsePolicy) -> Void) {
        guard webView === self.webView, !isRetired else { return decisionHandler(.cancel) }
        let status = (response.response as? HTTPURLResponse)?.statusCode ?? 0
        let allowed = response.response.url.flatMap { CanonicalURL.parse($0.absoluteString) }.map(deployment.allows) == true
        let reason: String?
        if !allowed { reason = "Server redirected outside its mount." }
        else if status >= 400 { reason = "The server returned HTTP \(status)." }
        else if !response.canShowMIMEType { reason = "Unable to load the server." }
        else { reason = nil }
        decisionHandler(reason == nil ? .allow : .cancel)
        if response.isForMainFrame, let reason { reject(reason) }
    }

    func webView(_ webView: WKWebView, didStartProvisionalNavigation navigation: WKNavigation!) {
        guard webView === self.webView, !isRetired, let navigation else { return }
        guard navigation !== pendingNavigation, !finishedNavigations.contains(navigation) else { return }
        let target = requestedURL ?? currentURL
        let replacement: Load = load == .reload && !isLive ? .reload : .page
        clearLoad()
        pendingNavigation = navigation
        requestedURL = target
        load = replacement
        resetInput()
        armDeadline()
        onEvent?(self, .inputChanged)
    }

    func webView(_ webView: WKWebView, didReceiveServerRedirectForProvisionalNavigation navigation: WKNavigation!) {
        guard webView === self.webView, !isRetired, let navigation, pendingNavigation === navigation else { return }
        if let raw = webView.url?.absoluteString,
           CanonicalURL.parse(raw).map(deployment.allows) != true {
            denial = "Server redirected outside its mount."
        }
    }

    func webView(_ webView: WKWebView, didCommit navigation: WKNavigation!) {
        guard webView === self.webView, !isRetired, let navigation, pendingNavigation === navigation else { return }
        guard let url = currentURL else {
            fail(denial ?? "Server redirected outside its mount.")
            return
        }
        let color = queuedColor
        clearLoad()
        committedNavigation = navigation
        document += 1
        lastCommitted = url
        desiredSteer = false
        resetInput()
        self.webView.pointer = PointerPolicy()
        applyBackground(color)
        onEvent?(self, .committed)
        publishEnvironment(force: true)
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        guard webView === self.webView, !isRetired, let navigation, navigation === committedNavigation else { return }
        snapshot()
        publishEnvironment(force: true)
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        guard webView === self.webView, !isRetired, let navigation, navigation === pendingNavigation else { return }
        let failure = error as NSError
        let interrupted = failure.domain == "WebKitErrorDomain" && failure.code == 102
        let cancelled = failure.domain == NSURLErrorDomain && failure.code == NSURLErrorCancelled
        if interrupted, denial != nil || load == .connect || load == .reload {
            fail(denial ?? "Unable to load the server.")
            return
        }
        if interrupted || cancelled {
            if load == .page || (cancelled && load == .reload && isLive) {
                clearLoad()
                onEvent?(self, .inputChanged)
            }
            return
        }
        fail("Unable to load the server.")
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        guard webView === self.webView, !isRetired, let navigation, navigation === pendingNavigation else { return }
        fail(denial ?? "Unable to load the server.")
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        guard webView === self.webView, !isRetired else { return }
        resetInput()
        self.webView.pointer = PointerPolicy()
        desiredSteer = false
        let now = clock()
        guard let route = lastCommitted, lastTermination.map({ now - $0 > 15 }) ?? true else {
            clearLoad()
            onEvent?(self, lastCommitted == nil ? .failed("Unable to load the server.") : .lost)
            return
        }
        lastTermination = now
        start(route, as: .recovery)
    }

    func webView(_ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration,
                 for navigationAction: WKNavigationAction, windowFeatures: WKWindowFeatures) -> WKWebView? {
        guard webView === self.webView, !isRetired else { return nil }
        openNewWindow(navigationAction)
        return nil
    }

    func webView(_ webView: WKWebView, requestMediaCapturePermissionFor origin: WKSecurityOrigin,
                 initiatedByFrame frame: WKFrameInfo, type: WKMediaCaptureType,
                 decisionHandler: @escaping @MainActor @Sendable (WKPermissionDecision) -> Void) {
        guard webView === self.webView, !isRetired, canInteract else { return decisionHandler(.deny) }
        decisionHandler(.prompt)
    }
}
