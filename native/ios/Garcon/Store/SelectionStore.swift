import Darwin
import Foundation

struct RestoredScene: Sendable {
    let deployment: Deployment
    let url: CanonicalURL
    let name: String?
}

@MainActor
final class SelectionStore {
    static let originLimit = 32
    static let sceneLimit = 32
    static let nameLimit = 120
    private let file: URL
    private var saved: SavedSelection
    private var pendingSceneRemovals: Set<String> = []

    var lastURL: String? { saved.lastURL }
    var recents: [String] { saved.recents ?? lastURL.map { [$0] } ?? [] }
    var names: [String: String] { saved.names }

    convenience init() throws {
        let directory = try FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask,
                                                     appropriateFor: nil, create: true)
        try self.init(file: directory.appendingPathComponent("com.garconcode.garcon/servers.json"))
    }

    init(file: URL) throws {
        self.file = file
        let data: Data
        do {
            data = try Data(contentsOf: file)
        } catch CocoaError.fileReadNoSuchFile {
            saved = SavedSelection()
            return
        } catch {
            throw PolicyError("Unable to read saved server settings.")
        }
        saved = try SavedSelection.decode(data)
    }

    static func serverName(_ input: String?) throws -> String? {
        guard let name = input?.trimmingCharacters(in: .whitespacesAndNewlines), !name.isEmpty else { return nil }
        guard name.unicodeScalars.count <= nameLimit,
              !name.unicodeScalars.contains(where: { $0.properties.generalCategory == .control }) else {
            throw PolicyError("Use a server name of at most 120 characters without control characters.")
        }
        return name
    }

    @discardableResult
    func select(_ deployment: Deployment, name input: String? = nil) throws -> String? {
        let name = try Self.serverName(input)
        let origin = deployment.origin
        if let mount = saved.mounts[origin] {
            if mount != deployment.mount {
                throw PolicyError("This origin was used with another mount: \(origin)\(mount). Use that base URL or a different hostname to keep credentials and drafts separate.")
            }
        } else if saved.mounts.count >= Self.originLimit {
            throw PolicyError("The server-origin limit has been reached. Clear the app's data before adding another origin.")
        }
        let url = deployment.url.text
        var next = saved
        next.mounts[origin] = deployment.mount
        next.recents = [url] + recents.filter { $0 != url }
        next.lastURL = url
        next.names[url] = name
        try persist(next)
        return name
    }

    func editRecent(_ original: String, deployment: Deployment, name input: String?) throws {
        let name = try Self.serverName(input)
        let url = deployment.url.text
        let existing = recents
        guard existing.contains(original) else { throw PolicyError("This server is no longer saved.") }
        guard original == url || !existing.contains(url) else { throw PolicyError("This server is already saved.") }
        let origin = deployment.origin
        if let mount = saved.mounts[origin], mount != deployment.mount {
            throw PolicyError("This origin was used with another mount: \(origin)\(mount). Use that base URL or a different hostname to keep credentials and drafts separate.")
        } else if saved.mounts[origin] == nil && saved.mounts.count >= Self.originLimit {
            throw PolicyError("The server-origin limit has been reached. Clear the app's data before adding another origin.")
        }
        var next = saved
        next.mounts[origin] = deployment.mount
        next.recents = existing.map { $0 == original ? url : $0 }
        if next.lastURL == original { next.lastURL = url }
        next.names[original] = nil
        next.names[url] = name
        try persist(next)
    }

    func removeRecent(_ url: String) throws {
        var next = saved
        next.recents = recents.filter { $0 != url }
        if next.lastURL == url { next.lastURL = next.recents?.first }
        try persist(next)
    }

    func scene(_ id: String) -> SavedScene? {
        guard !pendingSceneRemovals.contains(id) else { return nil }
        return saved.scenes.first { $0.id == id }
    }

    func restoreScene(_ id: String) -> RestoredScene? {
        guard let scene = scene(id), let deployment = try? Deployment.parse(scene.deploymentURL) else { return nil }
        let url = CanonicalURL.parse(scene.lastURL).flatMap { deployment.allows($0) ? $0 : nil }
        return RestoredScene(deployment: deployment, url: url ?? deployment.url, name: scene.name)
    }

    func restoreURL(_ id: String) -> CanonicalURL? {
        restoreScene(id)?.url
    }

    func saveScene(_ id: String, deployment: Deployment, url: CanonicalURL, name: String?) throws {
        guard !id.isEmpty, deployment.allows(url) else { throw PolicyError("Invalid scene destination.") }
        if let old = scene(id), old.deploymentURL == deployment.url.text, old.lastURL == url.text, old.name == name {
            return
        }
        var next = saved
        next.scenes.removeAll { $0.id == id || pendingSceneRemovals.contains($0.id) }
        next.scenes.append(SavedScene(id: id, deploymentURL: deployment.url.text, lastURL: url.text, name: name))
        next.scenes = Array(next.scenes.suffix(Self.sceneLimit))
        try persist(next, replacing: id)
    }

    func removeScene(_ id: String) throws {
        guard saved.scenes.contains(where: { $0.id == id }) else { return }
        pendingSceneRemovals.insert(id)
        try persist(saved)
    }

    private func persist(_ candidate: SavedSelection, replacing id: String? = nil) throws {
        var next = candidate
        next.scenes.removeAll { $0.id != id && pendingSceneRemovals.contains($0.id) }
        do {
            try FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        } catch {
            throw PolicyError("Unable to create the app settings directory.")
        }
        guard let data = try? JSONEncoder().encode(next) else { throw PolicyError("Unable to encode server settings.") }
        let temporary = file.appendingPathExtension("new")
        do {
            try data.write(to: temporary)
        } catch {
            throw PolicyError("Unable to save server settings.")
        }
        guard rename(temporary.path, file.path) == 0 else { throw PolicyError("Unable to publish server settings.") }
        saved = next
        pendingSceneRemovals.removeAll()
    }
}
