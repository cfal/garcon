import Foundation

struct ChooserServer: Identifiable, Equatable, Sendable {
    let url: String
    let name: String
    var id: String { url }

    var displayName: String {
        guard name.isEmpty else { return name }
        return (try? Deployment.parse(url))?.url.hostText ?? url
    }

    var insecure: Bool { chooserHTTP(url) }
}

struct ChooserModel: Sendable {
    enum Status: Equatable, Sendable {
        case selection
        case connecting(RestoredScene)
        case failed(RestoredScene, String)

        var target: RestoredScene? {
            switch self {
            case .selection:
                return nil
            case .connecting(let target), .failed(let target, _):
                return target
            }
        }

        var isConnecting: Bool {
            if case .connecting = self { return true }
            return false
        }
    }

    var storageError: String?
    var canDismiss = false
    var openURL: String?
    var status = Status.selection
    private(set) var servers: [ChooserServer] = []
    var canCancel: Bool { canDismiss || status.isConnecting }

    func status(for server: ChooserServer) -> Status {
        guard status.target?.deployment.url.text == server.url else { return .selection }
        return status
    }

    mutating func update(recents: [String], names: [String: String]) {
        var rows = recents.map { ChooserServer(url: $0, name: names[$0] ?? "") }
        if let target = status.target, !rows.contains(where: { $0.url == target.deployment.url.text }) {
            let url = target.deployment.url.text
            rows.insert(ChooserServer(url: url, name: names[url] ?? ""), at: 0)
        }
        servers = rows
    }
}

func chooserHTTP(_ url: String) -> Bool {
    (try? Deployment.parse(url))?.url.scheme == "http"
}
