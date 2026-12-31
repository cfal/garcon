import SwiftUI
import UIKit

@MainActor
final class SceneController: UIViewController {
    let id: String
    let chooser = ChooserState()
    private let app: AppDelegate
    private let sessionTimeout: Duration
    private lazy var chooserController = UIHostingController(rootView: ChooserView(state: chooser))
    private let cover = UIView()
    private var candidate: BrowserSession?
    private var originSceneId: String?
    private var reveal: Task<Void, Never>?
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
        addChild(chooserController)
        for overlay in [chooserController.view!, cover] {
            overlay.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview(overlay)
            NSLayoutConstraint.activate([
                overlay.topAnchor.constraint(equalTo: view.topAnchor),
                overlay.bottomAnchor.constraint(equalTo: view.bottomAnchor),
                overlay.leadingAnchor.constraint(equalTo: view.leadingAnchor),
                overlay.trailingAnchor.constraint(equalTo: view.trailingAnchor)
            ])
        }
        chooserController.didMove(toParent: self)
        chooser.performAction = { [weak self] action in self?.perform(action) }
    }

    func connect(_ intent: LaunchIntent) {
        loadViewIfNeeded()
        app.registry.register(self)
        switch intent {
        case .chooser(let origin):
            originSceneId = origin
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
        updateChooser()
    }

    private func updateChooser(_ status: ChooserModel.Status? = nil) {
        var model = chooser.model
        if let status { model.status = status }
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
        live?.setLive(false)
        updateChooser(status)
        chooserController.view.isHidden = false
        UIMenuSystem.main.setNeedsRebuild()
    }

    private func resume() {
        reveal?.cancel()
        cover.isHidden = true
        chooserController.view.endEditing(true)
        chooserController.view.isHidden = true
        chooserVisible = false
        routeCleared = false
        updateChooser(.selection)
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

    private func perform(_ action: ChooserState.Action) -> String? {
        guard chooserVisible, !closing else { return nil }
        do {
            switch action {
            case .connect(let url, let name):
                guard let store = app.store else { return app.storageError ?? "Unable to read saved server settings." }
                let deployment = try Deployment.parse(url)
                try store.select(deployment, name: name)
                app.registry.refreshChoosers()
                begin(RestoredScene(deployment: deployment, url: deployment.url))
            case .edit(let original, let url, let name):
                guard let store = app.store else { return app.storageError ?? "Unable to read saved server settings." }
                let deployment = try Deployment.parse(url)
                try store.editRecent(original, deployment: deployment, name: name)
                clearFailedAttempt(for: original)
                app.registry.refreshChoosers()
            case .remove(let url):
                try app.store?.removeRecent(url)
                clearFailedAttempt(for: url)
                app.registry.refreshChoosers()
            case .retry:
                if app.store == nil { app.loadStore() }
                else if let target = chooser.model.status.target {
                    if let live, isLiveTarget {
                        presentChooser(.connecting(target))
                        live.reload(target: target.url)
                    } else {
                        begin(target)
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
        guard case .failed(let target, _) = chooser.model.status, target.deployment.url.text == url else { return }
        routeCleared = true
        try? app.store?.removeScene(id)
        updateChooser(.selection)
    }

    @objc private func dismissChooser() {
        guard chooserVisible, !closing, chooser.model.canCancel else { return }
        chooser.firstLaunchHasDraft = false
        chooser.firstLaunchDismissal += 1
        chooserController.view.endEditing(true)
        if candidate != nil {
            candidate?.retire()
            candidate = nil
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
            resume()
            return
        }
        candidate?.retire()
        candidate = nil
        presentChooser(.connecting(target))
        do {
            let session = try BrowserSession(deployment: target.deployment, timeout: sessionTimeout)
            candidate = session
            session.onEvent = { [weak self] sender, event in self?.receive(event, from: sender) }
            let page = session.webView
            page.translatesAutoresizingMaskIntoConstraints = false
            view.insertSubview(page, belowSubview: chooserController.view)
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
            presentChooser(.failed(target, error.localizedDescription))
        }
    }

    private var isLiveTarget: Bool {
        chooser.model.status.target?.deployment.url == live?.deployment.url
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
                resume()
            case .failed(let reason):
                session.retire()
                candidate = nil
                if let target = chooser.model.status.target { presentChooser(.failed(target, reason)) }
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
            let target = RestoredScene(deployment: session.deployment,
                                       url: session.lastCommitted ?? session.deployment.url)
            presentChooser(.failed(target, reason))
        case .lost:
            let wasRetryingLive = retryingLive
            session.retire()
            live = nil
            if wasRetryingLive && candidate == nil {
                if let target = chooser.model.status.target {
                    presentChooser(.failed(target, "Unable to load the server."))
                }
            } else if !chooserVisible {
                presentChooser(.selection)
            } else {
                refreshChooser()
            }
        }
    }

    func saveRoute() {
        guard !closing, !routeCleared, let live, let committed = live.lastCommitted else { return }
        let url = live.isLoading ? committed : live.currentURL ?? committed
        try? app.store?.saveScene(id, deployment: live.deployment, url: url)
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
        originSceneId = nil
        presentChooser(.selection)
    }

    override var keyCommands: [UIKeyCommand]? {
        if chooserVisible && presentedViewController == nil && chooserController.presentedViewController == nil && chooser.model.canCancel {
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
                  ExternalLinkPolicy.allows(target, from: source, deployment: session.deployment) else { return }
            UIApplication.shared.open(url)
        })
        present(prompt, animated: true)
    }
}
