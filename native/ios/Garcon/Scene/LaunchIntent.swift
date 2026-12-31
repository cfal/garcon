import Foundation

enum LaunchIntent: Equatable, Sendable {
    static let openServer = "com.garconcode.garcon.open-server"

    case restore
    case chooser(originSceneId: String?)

    init(activities: Set<NSUserActivity>) {
        if let activity = activities.first(where: { $0.activityType == Self.openServer }) {
            self = .chooser(originSceneId: activity.userInfo?["originSceneId"] as? String)
        } else {
            self = .restore
        }
    }
}
