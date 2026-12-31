import CoreFoundation
import XCTest
@testable import Garcon

final class PolicyVectorTests: XCTestCase {
    @MainActor
    private func load() throws -> VectorRunner.Object {
        let file = try XCTUnwrap(Bundle(for: PolicyVectorTests.self).url(forResource: "policy-vectors", withExtension: "json"))
        let vectors = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: file)) as? VectorRunner.Object)
        return vectors
    }

    @MainActor
    func testSharedVectors() async throws {
        try VectorRunner().run(load())
    }

    @MainActor
    func testRejectsWrongExpectations() async throws {
        let changes: [String: VectorRunner.Object] = [
            "deployment": ["url": "https://wrong.test/"], "allows": ["allow": true],
            "navigation": ["action": "deny"], "external": ["open": false],
            "launchGate": ["admit": [false, false, true]], "serverName": ["name": "Wrong"],
            "backgroundColor": ["rgb": [1, 2, 3]], "savedSelection": ["lastUrl": NSNull()]
        ]
        for (section, change) in changes { try reject(section, change) }
    }

    @MainActor
    func testRejectsMalformedVectors() async throws {
        let malformed: [VectorRunner.Object] = [
            ["frame": "other"], ["gesture": 1], ["redirect": 0], ["method": NSNull()],
            ["only": ["kotlin"], "reason": "Filtered", "action": "unknown"], ["only": ["swift"]]
        ]
        for change in malformed { try reject("navigation", change) }
        try reject("savedSelection", ["restoreUrl": NSNull()])
        try reject("backgroundColor", [:], removing: ["rgb"])
        try reject("savedSelection", [:], removing: ["lastUrl", "recents"])
        try reject("deployment", [:], removing: ["url"])
        try reject("launchGate", ["atMs": [false, 999, 1000] as [Any]])
        try reject("localNetwork", ["prompt": 1])
        try reject("allows", [:], duplicate: true)
        try reject("allows", ["unexpected": true])
        try reject("serverName", [:], removing: ["name"])
        try reject("backgroundColor", ["rgb": [true, 0, 1] as [Any]])
    }

    @MainActor
    private func reject(_ section: String, _ change: VectorRunner.Object, removing: [String] = [],
                        duplicate: Bool = false) throws {
        let vectors = try load()
        let cases = try XCTUnwrap(vectors[section] as? [VectorRunner.Object])
        let limits = try XCTUnwrap(vectors["limits"] as? [String: Int])
        let first = try XCTUnwrap(cases.first)
        var altered = first.merging(change) { _, replacement in replacement }
        for key in removing { altered.removeValue(forKey: key) }
        let issues = VectorRunner().issues(section, duplicate ? [first, first] : [altered], limits)
        XCTAssertTrue(issues.contains { $0.contains(first["id"] as? String ?? "") }, "\(section): \(change)")
    }
}

@MainActor
private struct VectorRunner {
    typealias Object = [String: Any]

    let keys = [
        "deployment": "input url error",
        "allows": "deployment url allow",
        "navigation": "deployment url frame method redirect gesture action",
        "external": "deployment source target limitOffset open",
        "localNetwork": "url prompt",
        "launchGate": "atMs admit",
        "serverName": "input name error",
        "backgroundColor": "input rgb",
        "savedSelection": "json raw lastUrl recents restoreUrl fillScenes evictOldest fillOrigins select error"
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

    private struct Invalid: Error {
        let detail: String
    }

    private func require(_ valid: Bool, _ detail: String) throws {
        if !valid { throw Invalid(detail: detail) }
    }

    private func equal<T: Equatable>(_ actual: T?, _ expected: T?, _ label: String) throws {
        try require(actual == expected, "\(label) got \(String(describing: actual)), expected \(String(describing: expected))")
    }

    private func boolean(_ value: Any?) -> Bool {
        guard let number = value as? NSNumber else { return false }
        return CFGetTypeID(number as CFTypeRef) == CFBooleanGetTypeID()
    }

    private func integer(_ value: Any?) -> Bool {
        guard let number = value as? NSNumber, !boolean(number) else { return false }
        return !["f", "d"].contains(String(cString: number.objCType)) && value is Int
    }

    func run(_ vectors: Object) throws {
        try require(Set(vectors.keys) == Set(keys.keys).union(["schema", "limits"]), "Sections")
        try require(integer(vectors["schema"]) && vectors["schema"] as? Int == 1, "Schema")
        let raw = try XCTUnwrap(vectors["limits"] as? Object)
        try require(raw.values.allSatisfy { integer($0) }, "Noninteger limit")
        let limits = try XCTUnwrap(raw as? [String: Int])
        XCTAssertEqual(limits, [
            "origins": SelectionStore.originLimit, "scenes": SelectionStore.sceneLimit,
            "nameCharacters": SelectionStore.nameLimit, "externalUrlBytes": CanonicalURL.maxBytes,
            "launchGateMs": LaunchGate.intervalMs, "pointerRects": NavigationPolicy.pointerRects,
            "suppressMenuMs": NavigationPolicy.suppressMenuMs
        ])
        for section in keys.keys {
            let cases = try XCTUnwrap(vectors[section] as? [Object])
            for issue in issues(section, cases, limits) { XCTFail(issue) }
        }
    }

    func issues(_ section: String, _ cases: [Object], _ limits: [String: Int]) -> [String] {
        var failures = [String]()
        var ids = Set<String>()
        var count = 0
        for item in cases {
            let id = item["id"] as? String ?? ""
            let label = "\(section)/\(id)"
            do {
                try require(!id.isEmpty && ids.insert(id).inserted, "Missing or duplicate id")
                try validate(section, item)
                if let only = item["only"] as? [String], !only.contains("swift") { continue }
                if section == "localNetwork" { continue }
                count += 1
                do {
                    try check(section, item, limits, label)
                    try require(item["error"] == nil, "Expected rejection")
                } catch let error as PolicyError {
                    try equal(error.message, messages[item["error"] as? String ?? ""], label)
                }
            } catch {
                failures.append("\(label) \(error)")
            }
        }
        print("\(section) ran \(count) of \(cases.count) cases")
        if count == 0 && section != "localNetwork" { failures.append("Empty \(section)") }
        return failures
    }

    private func validate(_ section: String, _ item: Object) throws {
        let allowed = Set(((keys[section] ?? "") + " id only reason").components(separatedBy: " "))
        try require(Set(item.keys).isSubset(of: allowed), "Unexpected field")
        func text(_ key: String) -> String { item[key] as? String ?? "" }
        func present(_ key: String) -> Bool { !text(key).trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
        if item["only"] != nil {
            let only = item["only"] as? [String] ?? []
            try require(!only.isEmpty && Set(only).count == only.count && present("reason")
                && Set(only).isSubset(of: ["swift", "rust", "kotlin"]), "Restriction")
        }
        if item["reason"] != nil { try require(present("reason"), "Reason") }
        for key in ["input", "url", "deployment", "source", "target", "name", "select", "lastUrl", "restoreUrl", "raw"]
            where allowed.contains(key) {
            if item[key] == nil && ["name", "select", "lastUrl", "restoreUrl", "raw"].contains(key) { continue }
            if key == "url" && section == "deployment" && item["error"] != nil { continue }
            if item[key] is NSNull && (["lastUrl", "name"].contains(key) || (section == "navigation" && key == "deployment")) { continue }
            try require(item[key] is String && (key == "input" || present(key)), key)
        }
        for key in ["gesture", "redirect", "fillScenes", "fillOrigins", "evictOldest"] where item[key] != nil {
            try require(boolean(item[key]), key)
        }
        switch section {
        case "deployment", "serverName":
            let field = section == "deployment" ? "url" : "name"
            try require((item[field] != nil) != (item["error"] != nil), "Expectation")
            if item["error"] != nil {
                let codes = section == "deployment" ? ["invalid", "incomplete", "scheme", "extras", "mount"] : ["name"]
                try require(codes.contains(text("error")), "Error")
            }
        case "allows": try require(boolean(item["allow"]), "allow")
        case "localNetwork": try require(boolean(item["prompt"]), "prompt")
        case "navigation":
            try require(item["frame"] == nil || ["main", "subframe"].contains(text("frame")), "frame")
            try require(item["method"] == nil || present("method"), "method")
            try require(NavigationPolicy.Action(rawValue: text("action")) != nil, "action")
        case "external":
            try require(boolean(item["open"]), "open")
            if let offset = item["limitOffset"] {
                try require(integer(offset) && [0, 1].contains(offset as? Int ?? -1), "limitOffset")
            }
        case "launchGate":
            let times = item["atMs"] as? [Any] ?? []
            let admit = item["admit"] as? [Any] ?? []
            try require(!times.isEmpty && times.count == admit.count && admit.allSatisfy { boolean($0) }
                && times.allSatisfy { integer($0) && ($0 as? Int ?? -1) >= 0 }, "Cadence")
        case "backgroundColor":
            if item["rgb"] is NSNull { return }
            let rgb = item["rgb"] as? [Any] ?? []
            try require(rgb.count == 3 && rgb.allSatisfy { integer($0) && (0...255).contains($0 as? Int ?? -1) }, "rgb")
        case "savedSelection":
            try require((item["raw"] != nil) != (item["json"] != nil), "Input")
            if let json = item["json"] { try require(json is Object, "json") }
            if let recents = item["recents"] { try require(recents is [String], "recents") }
            try require((item["fillScenes"] as? Bool == true) == (item["evictOldest"] != nil), "evictOldest")
            let success = ["lastUrl", "recents", "restoreUrl", "evictOldest"].contains { item[$0] != nil }
            try require(success != (item["error"] != nil), "Expectation")
            if item["error"] != nil { try require(["settings", "origins", "conflict"].contains(text("error")), "Error") }
        default: throw Invalid(detail: section)
        }
    }

    private func check(_ section: String, _ item: Object, _ limits: [String: Int], _ label: String) throws {
        func text(_ key: String) throws -> String { try XCTUnwrap(item[key] as? String, label) }
        switch section {
        case "deployment":
            let deployment = try Deployment.parse(text("input"))
            try equal(deployment.url.text, item["url"] as? String, label)
        case "allows":
            let deployment = try Deployment.parse(text("deployment"))
            let url = CanonicalURL.parse(try text("url"))
            try equal(url.map(deployment.allows) ?? false, item["allow"] as? Bool, label)
        case "navigation":
            let deployment = try (item["deployment"] as? String).map(Deployment.parse)
            let action = NavigationPolicy.decide(.init(try text("url")), deployment: deployment,
                mainFrame: (item["frame"] as? String ?? "main") == "main",
                method: item["method"] as? String ?? "GET", redirect: item["redirect"] as? Bool ?? false,
                gesture: item["gesture"] as? Bool ?? true)
            try equal(action.rawValue, item["action"] as? String, label)
        case "external":
            let deployment = try Deployment.parse(text("deployment"))
            let source = try XCTUnwrap(CanonicalURL.parse(text("source")), label)
            var target = try text("target")
            if let offset = item["limitOffset"] as? Int {
                let padding = try XCTUnwrap(limits["externalUrlBytes"]) + offset - target.utf8.count
                guard padding >= 0 else { return XCTFail(label) }
                target += String(repeating: "x", count: padding)
            }
            let open = CanonicalURL.parse(target).map {
                ExternalLinkPolicy.allows($0, from: source, deployment: deployment)
            } ?? false
            try equal(open, item["open"] as? Bool, label)
        case "launchGate":
            var gate = LaunchGate()
            let times = try XCTUnwrap(item["atMs"] as? [Int], label)
            let actual = times.map { gate.admit(at: Int64($0)) }
            try equal(actual, item["admit"] as? [Bool], label)
        case "serverName":
            let name = try SelectionStore.serverName(text("input"))
            try equal(name, item["name"] as? String, label)
        case "backgroundColor":
            let rgb = NavigationPolicy.parseBackgroundColor(try text("input"))
            try equal(rgb?.map(Int.init), item["rgb"] as? [Int], label)
        case "savedSelection":
            try selection(item, limits, label)
        default: XCTFail(label)
        }
    }

    private func selection(_ item: Object, _ limits: [String: Int], _ label: String) throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let file = directory.appendingPathComponent("servers.json")
        if let raw = item["raw"] as? String {
            try Data(raw.utf8).write(to: file)
        } else {
            try JSONSerialization.data(withJSONObject: XCTUnwrap(item["json"], label)).write(to: file)
        }
        let store = try SelectionStore(file: file)
        if item["fillOrigins"] as? Bool == true {
            let count = try XCTUnwrap(limits["origins"])
            for i in 0..<count {
                try store.select(Deployment.parse("https://server\(i).test/"))
            }
        }
        if let input = item["select"] as? String { try store.select(Deployment.parse(input)) }
        if item["lastUrl"] != nil { try equal(store.lastURL, item["lastUrl"] as? String, label) }
        if item["recents"] != nil { try equal(store.recents, item["recents"] as? [String], label) }
        if let expected = item["restoreUrl"] as? String {
            let json = try XCTUnwrap(item["json"] as? Object, label)
            let scenes = try XCTUnwrap(json["scenes"] as? [Object], label)
            let id = try XCTUnwrap(scenes.first?["id"] as? String, label)
            try equal(store.restoreURL(id)?.text, expected, label)
        }
        if item["fillScenes"] as? Bool == true {
            let deployment = try Deployment.parse("https://example.test/")
            let count = try XCTUnwrap(limits["scenes"])
            for i in 0...count {
                try store.saveScene(String(i), deployment: deployment, url: deployment.url, name: nil)
            }
            try equal(store.scene("0") == nil, item["evictOldest"] as? Bool, label)
            for i in 1...count { XCTAssertNotNil(store.scene(String(i)), label) }
        }
    }
}
