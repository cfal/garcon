import UIKit

@objc(TaoSceneDelegate)
@MainActor
final class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?

    private var controller: SceneController? { window?.rootViewController as? SceneController }

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options: UIScene.ConnectionOptions) {
        guard session.role == .windowApplication, let scene = scene as? UIWindowScene,
              let app = UIApplication.shared.delegate as? AppDelegate else { return }
        let window = GarconWindow(windowScene: scene)
        let root = SceneController(app: app, id: session.persistentIdentifier)
        window.rootViewController = root
        self.window = window
        window.makeKeyAndVisible()
        root.connect(LaunchIntent(activities: options.userActivities))
    }

    func sceneWillResignActive(_ scene: UIScene) {
        controller?.saveRoute()
        controller?.live?.resetInput()
    }

    func sceneDidEnterBackground(_ scene: UIScene) { controller?.saveRoute() }

    func sceneDidDisconnect(_ scene: UIScene) {
        controller?.disconnect()
        window = nil
    }

    #if compiler(>=6.2)
    @available(iOS 26.0, *)
    func preferredWindowingControlStyle(for windowScene: UIWindowScene) -> UIWindowScene.WindowingControlStyle {
        .minimal
    }
    #endif
}
