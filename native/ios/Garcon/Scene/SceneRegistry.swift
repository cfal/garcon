import UIKit

@MainActor
final class SceneRegistry {
    private let entries = NSMapTable<NSString, SceneController>.strongToWeakObjects()
    private var controllers: [SceneController] {
        entries.objectEnumerator()?.allObjects.compactMap { $0 as? SceneController } ?? []
    }

    func register(_ controller: SceneController) {
        entries.setObject(controller, forKey: controller.id as NSString)
        refreshChoosers()
    }

    func unregister(_ controller: SceneController) {
        if entries.object(forKey: controller.id as NSString) === controller {
            entries.removeObject(forKey: controller.id as NSString)
        }
        refreshChoosers()
    }

    func refreshChoosers() {
        for controller in controllers { controller.refreshChooser() }
    }

    func deploymentURL(for id: String) -> String? {
        entries.object(forKey: id as NSString)?.live?.deployment.url.text
    }

    func foregroundActiveScenes() -> [SceneController] {
        controllers.filter { !$0.closing && $0.scene?.activationState == .foregroundActive }
    }

    private func others(_ id: String) -> [SceneController] {
        controllers.filter { $0.id != id && !$0.closing && $0.scene?.session.role == .windowApplication }
    }

    func hasOtherApplicationScene(excluding id: String) -> Bool {
        !others(id).isEmpty
    }

    func hasEmptyNonApplicationWindowScene() -> Bool {
        UIApplication.shared.connectedScenes.contains { scene in
            guard let window = scene as? UIWindowScene else { return false }
            return window.session.role != .windowApplication && window.windows.isEmpty
        }
    }

    func openChooser(from controller: SceneController) {
        guard UIApplication.shared.supportsMultipleScenes, !hasEmptyNonApplicationWindowScene(),
              let scene = controller.scene else {
            controller.chooseInPlace()
            return
        }
        let activity = NSUserActivity(activityType: LaunchIntent.openServer)
        activity.userInfo = ["originSceneId": controller.id]
        let options = UIScene.ActivationRequestOptions()
        options.requestingScene = scene
        let request = UISceneSessionActivationRequest(userActivity: activity, options: options)
        let original = controller.live
        UIApplication.shared.activateSceneSession(for: request) { [weak controller, weak original] _ in
            Task { @MainActor [weak controller, weak original] in
                guard let controller, let original, controller.live === original, original.canInteract else { return }
                controller.chooseInPlace()
            }
        }
    }

    static func focusID(preferred: String?, available: [String]) -> String? {
        if let preferred, available.contains(preferred) { return preferred }
        return available.first
    }

    func focusScene(preferredId: String?, excluding id: String) {
        let candidates = others(id).sorted { $0.live != nil && $1.live == nil }
        guard let target = Self.focusID(preferred: preferredId, available: candidates.map(\.id)),
              let session = candidates.first(where: { $0.id == target })?.scene?.session else { return }
        UIApplication.shared.activateSceneSession(for: UISceneSessionActivationRequest(session: session), errorHandler: nil)
    }

    func close(_ controller: SceneController) {
        guard !controller.closing, let scene = controller.scene else { return }
        guard hasOtherApplicationScene(excluding: controller.id) else {
            controller.closeLastWindow()
            return
        }
        controller.beginClose()
        refreshChoosers()
        UIApplication.shared.requestSceneSessionDestruction(scene.session, options: nil) { [weak controller] _ in
            Task { @MainActor [weak controller] in controller?.rollbackClose() }
        }
    }
}
