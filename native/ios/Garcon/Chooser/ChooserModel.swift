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
        case connecting(ChooserServer)
        case failed(ChooserServer, String)

        var server: ChooserServer? {
            switch self {
            case .selection:
                return nil
            case .connecting(let server), .failed(let server, _):
                return server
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

    mutating func update(recents: [String], names: [String: String]) {
        var rows = recents.map { ChooserServer(url: $0, name: names[$0] ?? "") }
        if let active = status.server, !rows.contains(where: { $0.url == active.url }) {
            rows.insert(active, at: 0)
        }
        servers = rows
    }
}

func chooserHTTP(_ url: String) -> Bool {
    (try? Deployment.parse(url))?.url.scheme == "http"
}
