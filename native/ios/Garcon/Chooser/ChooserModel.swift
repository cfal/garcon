import Foundation

struct ChooserModel: Sendable {
    enum Status: Equatable, Sendable {
        case selection
        case connecting
        case failed(String)
    }

    var url = ""
    var name = ""
    var error: String?
    var storageError: String?
    var canDismiss = false
    var status = Status.selection
    private(set) var recents: [String] = []
    private(set) var names: [String: String] = [:]
    private var edited = false

    var canSubmit: Bool { storageError == nil && status == .selection }
    var canCancel: Bool { canDismiss || status != .selection }
    var warnHTTP: Bool { (try? Deployment.parse(url))?.url.scheme == "http" }

    mutating func update(lastURL: String?, recents: [String], names: [String: String]) {
        self.recents = recents
        self.names = names.filter { !$0.value.isEmpty }
        if !edited {
            url = lastURL ?? ""
            name = names[url] ?? ""
        }
    }

    mutating func markSubmitted() {
        edited = true
        error = nil
    }

    mutating func enterURL(_ text: String) {
        guard text != url else { return }
        edited = true
        url = text
        name = names[(try? Deployment.parse(text))?.url.text ?? text] ?? ""
        error = nil
    }

    mutating func enterName(_ text: String) {
        guard text != name else { return }
        edited = true
        name = text
        error = nil
    }
}
