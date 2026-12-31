import UIKit

@MainActor
final class SceneRegistry {
    private var controllers: [SceneController] = []

    func register(_ controller: SceneController) {
        controllers.removeAll { $0.id == controller.id }
        controllers.append(controller)
        refreshChoosers()
    }

    func unregister(_ controller: SceneController) {
        controllers.removeAll { $0 === controller }
        refreshChoosers()
    }

    func refreshChoosers() {
        for controller in controllers { controller.refreshChooser() }
    }

    private func others(_ id: String) -> [SceneController] {
        controllers.filter { $0.id != id && !$0.closing && $0.scene?.session.role == .windowApplication }
    }

    func hasOtherApplicationScene(excluding id: String) -> Bool {
        !others(id).isEmpty
    }

    func openChooser(from controller: SceneController) {
        guard UIApplication.shared.supportsMultipleScenes, let scene = controller.scene else {
            controller.chooseInPlace()
            return
        }
        let activity = NSUserActivity(activityType: LaunchIntent.openServer)
        activity.userInfo = ["originSceneId": controller.id]
        let options = UIScene.ActivationRequestOptions()
        options.requestingScene = scene
        let request = UISceneSessionActivationRequest(userActivity: activity, options: options)
        let original = controller.live
        UIApplication.shared.activateSceneSession(for: request) { @Sendable [weak controller, weak original] _ in
            Task { @MainActor [weak controller, weak original] in
                guard let controller, let original, controller.live === original, original.canInteract else { return }
                controller.chooseInPlace()
            }
        }
    }

    static func focusID(preferred: String?, available: [String]) -> String? {
        available.first { $0 == preferred } ?? available.first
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
        UIApplication.shared.requestSceneSessionDestruction(scene.session, options: nil) { @Sendable [weak controller] _ in
            Task { @MainActor [weak controller] in controller?.rollbackClose() }
        }
    }
}
