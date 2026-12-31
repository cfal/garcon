import CoreFoundation
import XCTest
@testable import Garcon

final class PolicyVectorTests: XCTestCase {
    @MainActor
    private func load() throws -> VectorRunner.Object {
        let file = try XCTUnwrap(Bundle(for: PolicyVectorTests.self).url(forResource: "policy-vectors", withExtension: "json"))
        return try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: file)) as? VectorRunner.Object)
    }

    @MainActor
    func testSharedVectors() async throws {
        try VectorRunner(vectors: load()).run()
    }

    @MainActor
    func testRejectsWrongExpectations() async throws {
        let runner = try VectorRunner(vectors: load())
        let changes: [String: VectorRunner.Object] = [
            "deployment": ["url": "https://wrong.test/"], "allows": ["allow": true],
            "navigation": ["action": "deny"], "external": ["open": false],
            "serverName": ["name": "Wrong"], "backgroundColor": ["rgb": [1, 2, 3]],
            "savedSelection": ["lastUrl": NSNull()]
        ]
        for (section, change) in changes { try runner.reject(section, change) }
    }

    @MainActor
    func testRejectsInvalidFrameAndMissingColor() async throws {
        let runner = try VectorRunner(vectors: load())
        try runner.reject("navigation", ["frame": "other", "action": "deny"])
        try runner.reject("backgroundColor", [:], removing: ["rgb"])
    }
}

@MainActor
private struct VectorRunner {
    typealias Object = [String: Any]

    let sections = [
        "deployment", "allows", "navigation", "external", "localNetwork", "launchGate",
        "serverName", "backgroundColor", "savedSelection"
    ]

    let messages = [
        "invalid": "Enter a valid HTTP or HTTPS server URL.",
        "incomplete": "Enter a complete HTTP or HTTPS server URL.",
        "scheme": "Use an HTTP or HTTPS server URL.",
        "extras": "Use a server URL without credentials, query parameters, or a fragment.",
        "mount": "Use an unescaped server mount path without repeated slashes.",
        "settings": "Saved server settings are invalid.",
        "name": "Use a server name of at most 120 characters without control characters.",
        "origins": "The server-origin limit has been reached. Clear the app's data before adding another origin.",
        "conflict": "This origin was used with another mount: https://example.test/. Use that base URL or a different hostname to keep credentials and drafts separate."
    ]

    let vectors: Object
    let limits: [String: Int]

    init(vectors: Object) throws {
        self.vectors = vectors
        guard let limits = vectors["limits"] as? [String: Int] else { throw Invalid(detail: "Limits") }
        self.limits = limits
    }

    private struct Invalid: Error {
        let detail: String
    }

    private func unwrap<T>(_ value: T?, _ label: String = "Value") throws -> T {
        guard let value else { throw Invalid(detail: label) }
        return value
    }

    private func require(_ valid: Bool, _ detail: String) throws {
        if !valid { throw Invalid(detail: detail) }
    }

    private func equal<T: Equatable>(_ actual: T?, _ expected: T?, _ label: String) throws {
        try require(actual == expected, "\(label) got \(String(describing: actual)), expected \(String(describing: expected))")
    }

    private func flag(_ value: Any?, _ label: String) throws -> Bool {
        let number = try unwrap(value as? NSNumber, label)
        try require(CFGetTypeID(number as CFTypeRef) == CFBooleanGetTypeID(), label)
        return number.boolValue
    }

    func run() throws {
        try require(Set(vectors.keys) == Set(sections).union(["schema", "limits"]), "Sections")
        try require(vectors["schema"] as? Int == 1, "Schema")
        XCTAssertEqual(limits, [
            "origins": SelectionStore.originLimit, "scenes": SelectionStore.sceneLimit,
            "nameCharacters": SelectionStore.nameLimit, "externalUrlBytes": CanonicalURL.maxBytes,
            "launchGateMs": 1000, "pointerRects": NavigationPolicy.pointerRects,
            "suppressMenuMs": NavigationPolicy.suppressMenuMs
        ])
        for section in sections {
            let cases = try unwrap(vectors[section] as? [Object])
            for issue in issues(section, cases) { XCTFail(issue) }
        }
    }

    func reject(_ section: String, _ change: Object, removing: [String] = []) throws {
        let cases = try unwrap(vectors[section] as? [Object])
        let first = try unwrap(cases.first)
        var altered = first.merging(change) { _, replacement in replacement }
        for key in removing { altered.removeValue(forKey: key) }
        let failures = issues(section, [altered])
        XCTAssertTrue(failures.contains { $0.contains(first["id"] as? String ?? "") }, "\(section): \(change)")
    }

    private func issues(_ section: String, _ cases: [Object]) -> [String] {
        var failures = [String]()
        var ids = Set<String>()
        var count = 0
        for item in cases {
            let id = item["id"] as? String ?? ""
            let label = "\(section)/\(id)"
            do {
                try require(!id.isEmpty && ids.insert(id).inserted, "Missing or duplicate id")
                if let raw = item["only"] {
                    let only = try unwrap(raw as? [String], label)
                    if !only.contains("swift") { continue }
                }
                if section == "localNetwork" || section == "launchGate" { continue }
                count += 1
                do {
                    try check(section, item, label)
                    try require(item["error"] == nil, "Expected rejection")
                } catch let error as PolicyError {
                    try equal(error.message, messages[item["error"] as? String ?? ""], label)
                }
            } catch {
                failures.append("\(label) \(error)")
            }
        }
        print("\(section) ran \(count) of \(cases.count) cases")
        if count == 0 && section != "localNetwork" && section != "launchGate" { failures.append("Empty \(section)") }
        return failures
    }

    private func nullableText(_ key: String, _ item: Object, _ label: String) throws -> String? {
        guard let raw = item[key], !(raw is NSNull) else { return nil }
        return try unwrap(raw as? String, label)
    }

    private func check(_ section: String, _ item: Object, _ label: String) throws {
        func text(_ key: String) throws -> String { try unwrap(item[key] as? String, label) }
        func optionalText(_ key: String) throws -> String? {
            guard let raw = item[key] else { return nil }
            return try unwrap(raw as? String, label)
        }
        func optionalFlag(_ key: String, fallback: Bool) throws -> Bool {
            guard let raw = item[key] else { return fallback }
            return try flag(raw, label)
        }
        switch section {
        case "deployment":
            let deployment = try Deployment.parse(text("input"))
            try equal(deployment.url.text, item["url"] as? String, label)
        case "allows":
            let deployment = try Deployment.parse(text("deployment"))
            let url = CanonicalURL.parse(try text("url"))
            try equal(url.map(deployment.allows) ?? false, flag(item["allow"], label), label)
        case "navigation":
            let deployment = try nullableText("deployment", item, label).map(Deployment.parse)
            let frame = try optionalText("frame") ?? "main"
            try require(["main", "subframe"].contains(frame), label)
            let action = NavigationPolicy.decide(try text("url"), deployment: deployment,
                mainFrame: frame == "main",
                method: try optionalText("method") ?? "GET", redirect: try optionalFlag("redirect", fallback: false),
                gesture: try optionalFlag("gesture", fallback: true))
            try equal(action.rawValue, item["action"] as? String, label)
        case "external":
            let deployment = try Deployment.parse(text("deployment"))
            let source = try unwrap(CanonicalURL.parse(text("source")), label)
            var target = try text("target")
            if let raw = item["limitOffset"] {
                let offset = try unwrap(raw as? Int, label)
                let padding = try unwrap(limits["externalUrlBytes"]) + offset - target.utf8.count
                try require(padding >= 0, label)
                target += String(repeating: "x", count: padding)
            }
            let open = CanonicalURL.parse(target).map {
                ExternalLinkPolicy.allows($0, from: source, deployment: deployment)
            } ?? false
            try equal(open, flag(item["open"], label), label)
        case "serverName":
            let name = try SelectionStore.serverName(text("input"))
            try equal(name, nullableText("name", item, label), label)
        case "backgroundColor":
            try require(item["rgb"] is NSNull || item["rgb"] is [Int], label)
            let expected = item["rgb"] as? [Int]
            let rgb = NavigationPolicy.parseBackgroundColor(try text("input"))
            try equal(rgb?.map(Int.init), expected, label)
        case "savedSelection":
            try selection(item, label)
        default:
            try require(false, label)
        }
    }

    private func selection(_ item: Object, _ label: String) throws {
        let directory = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let file = directory.appendingPathComponent("servers.json")
        if let value = item["raw"] {
            let raw = try unwrap(value as? String, label)
            try Data(raw.utf8).write(to: file)
        } else {
            try JSONSerialization.data(withJSONObject: unwrap(item["json"], label)).write(to: file)
        }
        let store = try SelectionStore(file: file)
        if let raw = item["fillOrigins"], try flag(raw, label) {
            let count = try unwrap(limits["origins"])
            for index in 0..<count {
                try store.select(Deployment.parse("https://server\(index).test/"))
            }
        }
        if let raw = item["select"] {
            try store.select(Deployment.parse(unwrap(raw as? String, label)))
        }
        if item["lastUrl"] != nil {
            try equal(store.lastURL, nullableText("lastUrl", item, label), label)
        }
        if let raw = item["recents"] {
            try equal(store.recents, unwrap(raw as? [String], label), label)
        }
        if let raw = item["restoreUrl"] {
            let expected = try unwrap(raw as? String, label)
            let json = try unwrap(item["json"] as? Object, label)
            let scenes = try unwrap(json["scenes"] as? [Object], label)
            let id = try unwrap(scenes.first?["id"] as? String, label)
            try equal(store.restoreScene(id)?.url.text, expected, label)
        }
        if let raw = item["fillScenes"], try flag(raw, label) {
            let deployment = try Deployment.parse("https://example.test/")
            let count = try unwrap(limits["scenes"])
            for index in 0...count {
                try store.saveScene(String(index), deployment: deployment, url: deployment.url)
            }
            if let expected = item["evictOldest"] {
                try equal(store.scene("0") == nil, flag(expected, label), label)
            }
            for index in 1...count { try require(store.scene(String(index)) != nil, label) }
        }
    }
}
