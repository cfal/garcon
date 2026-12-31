import UIKit

@MainActor
final class SceneController: UIViewController {
    let id: String
    private let app: AppDelegate
    private let sessionTimeout: Duration
    private let chooser = ChooserViewController()
    private let cover = UIView()
    private var candidate: BrowserSession?
    private var retryTarget: RestoredScene?
    private var originSceneId: String?
    private var liveName: String?
    private var reveal: Task<Void, Never>?
    private var gate = LaunchGate()
    private var routeCleared = false
    private(set) var closing = false
    private(set) var live: BrowserSession?
    private(set) var chooserVisible = true
    var scene: UIWindowScene? { viewIfLoaded?.window?.windowScene }
    var interactiveSession: BrowserSession? {
        guard !closing, !chooserVisible, presentedViewController == nil,
              let live, live.canInteract else { return nil }
        return live
    }

    init(app: AppDelegate, id: String, sessionTimeout: Duration = .seconds(10)) {
        self.sessionTimeout = sessionTimeout
        self.app = app
        self.id = id
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { return nil }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = ChooserTheme.background
        view.keyboardLayoutGuide.followsUndockedKeyboard = false
        view.keyboardLayoutGuide.usesBottomSafeArea = false
        cover.backgroundColor = ChooserTheme.background
        cover.isHidden = true
        addChild(chooser)
        for overlay in [chooser.view!, cover] {
            overlay.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview(overlay)
            NSLayoutConstraint.activate([
                overlay.topAnchor.constraint(equalTo: view.topAnchor),
                overlay.bottomAnchor.constraint(equalTo: view.bottomAnchor),
                overlay.leadingAnchor.constraint(equalTo: view.leadingAnchor),
                overlay.trailingAnchor.constraint(equalTo: view.trailingAnchor)
            ])
        }
        chooser.didMove(toParent: self)
        chooser.performAction = { [weak self] action in self?.perform(action) }
    }

    func connect(_ intent: LaunchIntent) {
        loadViewIfNeeded()
        app.registry.register(self)
        switch intent {
        case .chooser(let origin):
            originSceneId = origin
            refreshChooser()
        case .restore:
            if let saved = app.store?.restoreScene(id) {
                begin(saved, restoring: true)
            }
        }
    }

    func disconnect() {
        saveRoute()
        app.registry.unregister(self)
        reveal?.cancel()
        candidate?.retire()
        candidate = nil
        live?.retire()
        live = nil
    }

    func refreshChooser() {
        guard chooserVisible else { return }
        updateChooser { _ in }
    }

    private func updateChooser(_ edit: (inout ChooserModel) -> Void) {
        var model = chooser.model
        edit(&model)
        model.storageError = app.storageError
        model.canDismiss = live != nil || app.registry.hasOtherApplicationScene(excluding: id)
        model.openURL = live?.deployment.url.text
        if let store = app.store {
            model.update(recents: store.recents, names: store.names)
        }
        chooser.model = model
    }

    private func presentChooser(_ status: ChooserModel.Status) {
        reveal?.cancel()
        cover.isHidden = true
        chooserVisible = true
        live?.webView.endEditing(true)
        live?.webView.isUserInteractionEnabled = false
        live?.webView.accessibilityElementsHidden = true
        live?.setLive(false)
        updateChooser { $0.status = status }
        chooser.view.isHidden = false
        UIMenuSystem.main.setNeedsRebuild()
    }

    private func resume() {
        reveal?.cancel()
        cover.isHidden = true
        chooser.view.endEditing(true)
        chooser.view.isHidden = true
        chooserVisible = false
        retryTarget = nil
        routeCleared = false
        live?.webView.isUserInteractionEnabled = true
        live?.webView.accessibilityElementsHidden = false
        live?.setLive(true)
        view.backgroundColor = live?.background ?? ChooserTheme.background
        saveRoute()
    }

    func chooseInPlace() {
        guard !closing, !chooserVisible, live != nil else { return }
        routeCleared = true
        try? app.store?.removeScene(id)
        presentChooser(.selection)
    }

    private func perform(_ action: ChooserViewController.Action) -> String? {
        guard chooserVisible, !closing else { return nil }
        do {
            switch action {
            case .connect(let url, let name):
                guard let store = app.store else { return app.storageError ?? "Unable to read saved server settings." }
                let deployment = try Deployment.parse(url)
                let savedName = try store.select(deployment, name: name)
                app.registry.refreshChoosers()
                begin(RestoredScene(deployment: deployment, url: deployment.url, name: savedName))
            case .edit(let original, let url, let name):
                guard let store = app.store else { return app.storageError ?? "Unable to read saved server settings." }
                let deployment = try Deployment.parse(url)
                let savedName = try store.editRecent(original, deployment: deployment, name: name)
                if original == deployment.url.text, live?.deployment.url == deployment.url { liveName = savedName }
                clearFailedAttempt(for: original)
                app.registry.refreshChoosers()
            case .remove(let url):
                try app.store?.removeRecent(url)
                clearFailedAttempt(for: url)
                app.registry.refreshChoosers()
            case .retry:
                if app.store == nil { app.loadStore() }
                else if let retryTarget {
                    if let live, isLiveTarget {
                        presentChooser(.connecting(retryTarget.chooserServer))
                        live.reload(target: retryTarget.url)
                    } else {
                        begin(retryTarget)
                    }
                }
            case .cancel: dismissChooser()
            }
            return nil
        } catch {
            return error.localizedDescription
        }
    }

    private func clearFailedAttempt(for url: String) {
        guard case .failed(let server, _) = chooser.model.status, server.url == url else { return }
        retryTarget = nil
        routeCleared = true
        try? app.store?.removeScene(id)
        chooser.model.status = .selection
    }

    @objc private func dismissChooser() {
        guard chooserVisible, !closing, chooser.model.canCancel else { return }
        chooser.view.endEditing(true)
        if candidate != nil {
            candidate?.retire()
            candidate = nil
            retryTarget = nil
            presentChooser(.selection)
        } else if let live {
            if retryingLive { live.cancelReload() }
            resume()
        } else if app.registry.hasOtherApplicationScene(excluding: id) {
            app.registry.focusScene(preferredId: originSceneId, excluding: id)
            app.registry.close(self)
        }
    }

    private func begin(_ target: RestoredScene, restoring: Bool = false) {
        if let live, live.deployment.url == target.deployment.url {
            liveName = target.name
            resume()
            return
        }
        candidate?.retire()
        candidate = nil
        retryTarget = target
        presentChooser(.connecting(target.chooserServer))
        do {
            let session = try BrowserSession(deployment: target.deployment, timeout: sessionTimeout)
            candidate = session
            session.onEvent = { [weak self] sender, event in self?.receive(event, from: sender) }
            let page = session.webView
            page.translatesAutoresizingMaskIntoConstraints = false
            page.isUserInteractionEnabled = false
            page.accessibilityElementsHidden = true
            view.insertSubview(page, belowSubview: chooser.view)
            NSLayoutConstraint.activate([
                page.topAnchor.constraint(equalTo: view.topAnchor),
                page.leadingAnchor.constraint(equalTo: view.leadingAnchor),
                page.trailingAnchor.constraint(equalTo: view.trailingAnchor),
                page.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor)
            ])
            view.layoutIfNeeded()
            if restoring {
                cover.isHidden = false
                reveal = Task { [weak self, weak session] in
                    do { try await Task.sleep(for: .seconds(1)) } catch { return }
                    guard let self, let session, candidate === session else { return }
                    cover.isHidden = true
                }
            }
            session.connect(to: target.url)
        } catch {
            presentChooser(.failed(target.chooserServer, error.localizedDescription))
        }
    }

    private var isLiveTarget: Bool {
        retryTarget != nil && retryTarget?.deployment.url == live?.deployment.url
    }

    private var retryingLive: Bool {
        chooserVisible && chooser.model.status.isConnecting && isLiveTarget
    }

    private func receive(_ event: BrowserSession.Event, from session: BrowserSession) {
        if candidate === session {
            switch event {
            case .committed:
                candidate = nil
                live?.retire()
                live = session
                liveName = retryTarget?.name
                resume()
            case .failed(let reason):
                session.retire()
                candidate = nil
                if let retryTarget { presentChooser(.failed(retryTarget.chooserServer, reason)) }
            default: break
            }
            return
        }
        guard session === live, !closing else { return }
        switch event {
        case .committed:
            if retryingLive { resume() } else { saveRoute() }
        case .routeChanged: saveRoute()
        case .inputChanged: UIMenuSystem.main.setNeedsRebuild()
        case .backgroundChanged: view.backgroundColor = session.background
        case .chooser:
            if interactiveSession != nil { app.registry.openChooser(from: self) }
        case .reload: interactiveSession?.reload()
        case .close:
            if interactiveSession != nil { app.registry.close(self) }
        case .external(let target): promptExternal(target, session: session)
        case .failed(let reason):
            guard !chooserVisible || retryingLive else { return }
            let url = session.lastCommitted ?? session.deployment.url
            let target = RestoredScene(deployment: session.deployment, url: url, name: liveName)
            retryTarget = target
            presentChooser(.failed(target.chooserServer, reason))
        case .lost:
            let wasRetryingLive = retryingLive
            session.retire()
            live = nil
            liveName = nil
            if wasRetryingLive && candidate == nil {
                if let retryTarget { presentChooser(.failed(retryTarget.chooserServer, "Unable to load the server.")) }
            } else if !chooserVisible {
                presentChooser(.selection)
            } else { refreshChooser() }
        }
    }

    func saveRoute() {
        guard !closing, !routeCleared, let live, let committed = live.lastCommitted else { return }
        let url = live.isLoading ? committed : live.currentURL ?? committed
        try? app.store?.saveScene(id, deployment: live.deployment, url: url, name: liveName)
    }

    func beginClose() {
        closing = true
        live?.setLive(false)
        try? app.store?.removeScene(id)
    }

    func rollbackClose() {
        guard closing else { return }
        closing = false
        live?.setLive(!chooserVisible)
        saveRoute()
        app.registry.refreshChoosers()
    }

    func closeLastWindow() {
        guard let live else { return }
        try? app.store?.removeScene(id)
        live.retire()
        self.live = nil
        liveName = nil
        originSceneId = nil
        presentChooser(.selection)
    }

    override var keyCommands: [UIKeyCommand]? {
        if chooserVisible && presentedViewController == nil && chooser.presentedViewController == nil && chooser.model.canCancel {
            return [
                UIKeyCommand(input: UIKeyCommand.inputEscape, modifierFlags: [], action: #selector(dismissChooser)),
                UIKeyCommand(input: ".", modifierFlags: .command, action: #selector(dismissChooser))
            ]
        }
        guard interactiveSession?.steerActive == true else { return nil }
        let command = UIKeyCommand(input: "\r", modifierFlags: .control, action: #selector(garconNativeSteerOrSubmit))
        command.wantsPriorityOverSystemBehavior = true
        return [command]
    }

    @objc private func garconNativeSteerOrSubmit() { interactiveSession?.steer() }

    private func promptExternal(_ url: URL, session: BrowserSession) {
        guard session === interactiveSession, let source = session.currentURL,
              let target = CanonicalURL.parse(url.absoluteString),
              ExternalLinkPolicy.allows(target, from: source, deployment: session.deployment) else { return }
        let document = session.document
        let prompt = UIAlertController(title: "Open external link?", message: target.text, preferredStyle: .alert)
        prompt.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        prompt.addAction(UIAlertAction(title: "Open", style: .default) { [weak self, weak session] _ in
            guard let self, let session, live === session, !closing, !chooserVisible, session.canInteract,
                  session.document == document, let source = session.currentURL,
                  ExternalLinkPolicy.allows(target, from: source, deployment: session.deployment),
                  gate.admit() else { return }
            UIApplication.shared.open(url)
        })
        present(prompt, animated: true)
    }
}

private extension RestoredScene {
    var chooserServer: ChooserServer { ChooserServer(url: deployment.url.text, name: name ?? "") }
}
