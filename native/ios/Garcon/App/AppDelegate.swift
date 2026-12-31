import UIKit

@main
@MainActor
final class AppDelegate: UIResponder, UIApplicationDelegate {
    let registry = SceneRegistry()
    private(set) var store: SelectionStore?
    private(set) var storageError: String?

    func application(_ application: UIApplication,
                     willFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        loadStore()
        return true
    }

    func loadStore(make: @MainActor () throws -> SelectionStore = { try SelectionStore() }) {
        guard store == nil else { return }
        do {
            store = try make()
            storageError = nil
        } catch {
            storageError = error.localizedDescription
        }
        registry.refreshChoosers()
    }

    static func configuration(for role: UISceneSession.Role) -> UISceneConfiguration {
        let configuration = UISceneConfiguration(name: nil, sessionRole: role)
        if role == .windowApplication { configuration.delegateClass = SceneDelegate.self }
        return configuration
    }

    func application(_ application: UIApplication, configurationForConnecting session: UISceneSession,
                     options: UIScene.ConnectionOptions) -> UISceneConfiguration {
        Self.configuration(for: session.role)
    }

    func application(_ application: UIApplication, didDiscardSceneSessions sessions: Set<UISceneSession>) {
        discard(sessions.map(\.persistentIdentifier))
    }

    func discard(_ ids: [String]) {
        guard let store else { return }
        for id in ids { try? store.removeScene(id) }
    }
}
