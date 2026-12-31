import Foundation

struct SavedScene: Codable, Sendable {
    let id: String
    let deploymentURL: String
    let lastURL: String
    let name: String?

    enum CodingKeys: String, CodingKey, CaseIterable {
        case id, name
        case deploymentURL = "deployment_url"
        case lastURL = "last_url"
    }
}

struct SavedSelection: Codable, Sendable {
    var lastURL: String?
    var mounts: [String: String] = [:]
    var recents: [String]?
    var names: [String: String] = [:]
    var scenes: [SavedScene] = []

    enum CodingKeys: String, CodingKey, CaseIterable {
        case lastURL = "last_url"
        case mounts, recents, names, scenes
    }

    init() {}

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        lastURL = try values.decodeIfPresent(String.self, forKey: .lastURL)
        mounts = try values.decode([String: String].self, forKey: .mounts)
        recents = try values.decodeIfPresent([String].self, forKey: .recents)
        if values.contains(.names) { names = try values.decode([String: String].self, forKey: .names) }
        if values.contains(.scenes) { scenes = try values.decode([SavedScene].self, forKey: .scenes) }
    }

    func encode(to encoder: Encoder) throws {
        var values = encoder.container(keyedBy: CodingKeys.self)
        try values.encode(lastURL, forKey: .lastURL)
        try values.encode(mounts, forKey: .mounts)
        try values.encode(recents, forKey: .recents)
        try values.encode(names, forKey: .names)
        if !scenes.isEmpty { try values.encode(scenes, forKey: .scenes) }
    }

    static func decode(_ data: Data) throws -> Self {
        let invalid = PolicyError("Saved server settings are invalid.")
        do {
            guard let object = try JSONSerialization.jsonObject(with: data) as? [String: Any],
                  Set(object.keys).isSubset(of: CodingKeys.allCases.map(\.rawValue)) else { throw invalid }
            for scene in object["scenes"] as? [[String: Any]] ?? [] {
                guard Set(scene.keys).isSubset(of: SavedScene.CodingKeys.allCases.map(\.rawValue)) else {
                    throw invalid
                }
            }
            return try JSONDecoder().decode(Self.self, from: data)
        } catch {
            throw invalid
        }
    }
}
