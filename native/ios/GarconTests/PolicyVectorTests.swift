import XCTest
@testable import Garcon

final class PolicyVectorTests: XCTestCase {
    @MainActor
    func testSharedVectors() async throws {
        let file = try XCTUnwrap(Bundle(for: PolicyVectorTests.self).url(forResource: "policy-vectors", withExtension: "json"))
        let vectors = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: file)) as? VectorRunner.Object)
        try VectorRunner().run(vectors)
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

    func run(_ vectors: Object) throws {
        XCTAssertEqual(Set(vectors.keys), Set(keys.keys).union(["schema", "limits"]))
        XCTAssertEqual(try JSONSerialization.data(withJSONObject: vectors["schema"] ?? NSNull(), options: .fragmentsAllowed), Data("1".utf8))
        let limits = try XCTUnwrap(vectors["limits"] as? [String: Int])
        XCTAssertEqual(limits, [
            "origins": SelectionStore.originLimit, "scenes": SelectionStore.sceneLimit,
            "nameCharacters": SelectionStore.nameLimit, "externalUrlBytes": CanonicalURL.maxBytes,
            "launchGateMs": LaunchGate.intervalMs, "pointerRects": NavigationPolicy.pointerRects,
            "suppressMenuMs": NavigationPolicy.suppressMenuMs
        ])
        for (section, fields) in keys {
            let allowed = Set((fields + " id only reason").components(separatedBy: " "))
            var ids = Set<String>()
            var count = 0
            guard let cases = vectors[section] as? [Object] else {
                XCTFail("Missing or invalid section \(section)")
                continue
            }
            for item in cases {
                guard let id = item["id"] as? String, !id.isEmpty else {
                    XCTFail("Missing id in \(section)")
                    continue
                }
                let label = "\(section)/\(id)"
                XCTAssertTrue(ids.insert(id).inserted, "Duplicate \(label)")
                XCTAssertTrue(Set(item.keys).isSubset(of: allowed), "Unexpected key in \(label)")
                if item["only"] != nil {
                    guard let only = item["only"] as? [String], !only.isEmpty,
                          Set(only).isSubset(of: ["swift", "rust", "kotlin"]),
                          let reason = item["reason"] as? String,
                          !reason.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
                        XCTFail("Invalid platform restriction in \(label)")
                        continue
                    }
                    if !only.contains("swift") { continue }
                }
                if section == "localNetwork" { continue }
                count += 1
                do {
                    try check(section, item, limits, label)
                    XCTAssertNil(item["error"], "Expected rejection in \(label)")
                } catch let error as PolicyError {
                    let expected = messages[item["error"] as? String ?? ""]
                    XCTAssertEqual(error.message, expected, label)
                } catch {
                    XCTFail("\(label) failed with \(error)")
                }
            }
            print("\(section) ran \(count) of \(cases.count) cases")
            if section != "localNetwork" { XCTAssertGreaterThan(count, 0, section) }
        }
    }

    private func check(_ section: String, _ item: Object, _ limits: [String: Int], _ label: String) throws {
        func text(_ key: String) throws -> String { try XCTUnwrap(item[key] as? String, label) }
        switch section {
        case "deployment":
            let deployment = try Deployment.parse(text("input"))
            XCTAssertEqual(deployment.url.text, item["url"] as? String, label)
        case "allows":
            let deployment = try Deployment.parse(text("deployment"))
            let url = CanonicalURL.parse(try text("url"))
            XCTAssertEqual(url.map(deployment.allows) ?? false, item["allow"] as? Bool, label)
        case "navigation":
            let deployment = try (item["deployment"] as? String).map(Deployment.parse)
            let action = NavigationPolicy.decide(.init(try text("url")), deployment: deployment,
                mainFrame: (item["frame"] as? String ?? "main") == "main",
                method: item["method"] as? String ?? "GET", redirect: item["redirect"] as? Bool ?? false,
                gesture: item["gesture"] as? Bool ?? true)
            XCTAssertEqual(action.rawValue, item["action"] as? String, label)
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
            XCTAssertEqual(open, item["open"] as? Bool, label)
        case "launchGate":
            var gate = LaunchGate()
            let times = try XCTUnwrap(item["atMs"] as? [Int], label)
            let actual = times.map { gate.admit(at: Int64($0)) }
            XCTAssertEqual(actual, item["admit"] as? [Bool], label)
        case "serverName":
            let name = try SelectionStore.serverName(text("input"))
            XCTAssertNotNil(item["name"], label)
            XCTAssertEqual(name, item["name"] as? String, label)
        case "backgroundColor":
            let rgb = NavigationPolicy.parseBackgroundColor(try text("input"))
            XCTAssertNotNil(item["rgb"], label)
            XCTAssertEqual(rgb?.map(Int.init), item["rgb"] as? [Int], label)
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
        if item["lastUrl"] != nil { XCTAssertEqual(store.lastURL, item["lastUrl"] as? String, label) }
        if item["recents"] != nil { XCTAssertEqual(store.recents, item["recents"] as? [String], label) }
        if let expected = item["restoreUrl"] as? String {
            let json = try XCTUnwrap(item["json"] as? Object, label)
            let scenes = try XCTUnwrap(json["scenes"] as? [Object], label)
            let id = try XCTUnwrap(scenes.first?["id"] as? String, label)
            XCTAssertEqual(store.restoreURL(id)?.text, expected, label)
        }
        if item["fillScenes"] as? Bool == true {
            let deployment = try Deployment.parse("https://example.test/")
            let count = try XCTUnwrap(limits["scenes"])
            for i in 0...count {
                try store.saveScene(String(i), deployment: deployment, url: deployment.url, name: nil)
            }
            XCTAssertEqual(store.scene("0") == nil, item["evictOldest"] as? Bool, label)
            for i in 1...count { XCTAssertNotNil(store.scene(String(i)), label) }
        }
    }
}
