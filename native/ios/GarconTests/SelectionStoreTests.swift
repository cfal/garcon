import XCTest
@testable import Garcon

final class SelectionStoreTests: XCTestCase {
    @MainActor
    func testCorruptionCannotBeOverwritten() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let file = dir.appendingPathComponent("servers.json")
        for raw in ["{}", "{\"mounts\":{},\"names\":null}", "{\"mounts\":{},\"scenes\":null}"] {
            let data = Data(raw.utf8)
            try data.write(to: file)
            XCTAssertThrowsError(try SelectionStore(file: file))
            XCTAssertEqual(try Data(contentsOf: file), data)
        }
    }

    @MainActor
    func testPersistenceAndFailedRemoval() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        let file = dir.appendingPathComponent("servers.json")
        let store = try SelectionStore(file: file)
        let d = try Deployment.parse("https://example.test/work/")
        try store.select(d, name: " Work ")
        try store.removeRecent(d.url.text)
        XCTAssertThrowsError(try store.select(Deployment.parse("https://example.test/other/")))
        XCTAssertTrue(store.recents.isEmpty)
        let route = try XCTUnwrap(CanonicalURL.parse(d.url.text + "chat#top"))
        try store.saveScene("one", deployment: d, url: d.url, name: nil)
        try store.saveScene("one", deployment: d, url: route, name: "Work")
        XCTAssertEqual(try SelectionStore(file: file).restoreURL("one"), route)
        let blocker = file.appendingPathExtension("new")
        try FileManager.default.createDirectory(at: blocker, withIntermediateDirectories: false)
        XCTAssertThrowsError(try store.removeScene("one"))
        XCTAssertNil(store.scene("one"))
        XCTAssertNotNil(try SelectionStore(file: file).scene("one"))
        try FileManager.default.removeItem(at: blocker)
        try store.select(d)
        let restored = try SelectionStore(file: file)
        XCTAssertNil(restored.scene("one"))
        XCTAssertNil(restored.names[d.url.text])
        let json = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: file)) as? [String: Any])
        XCTAssertNil(json["scenes"])
    }

    @MainActor
    func testEditRecentPreservesOrderAndRejectsDuplicates() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        let store = try SelectionStore(file: dir.appendingPathComponent("servers.json"))
        let first = try Deployment.parse("https://first.test/")
        let second = try Deployment.parse("https://second.test/")
        let third = try Deployment.parse("https://third.test/")
        try store.select(second, name: "Second")
        try store.select(first, name: "First")
        try store.select(third, name: "Third")
        let corrected = try Deployment.parse("https://corrected.test/work/")
        try store.editRecent(first.url.text, deployment: corrected, name: "Corrected")
        XCTAssertEqual(store.recents, [third.url.text, corrected.url.text, second.url.text])
        XCTAssertEqual(store.names[corrected.url.text], "Corrected")
        XCTAssertNil(store.names[first.url.text])
        XCTAssertEqual(store.lastURL, third.url.text)
        try store.editRecent(corrected.url.text, deployment: corrected, name: "Renamed")
        XCTAssertEqual(store.recents, [third.url.text, corrected.url.text, second.url.text])
        XCTAssertEqual(store.names[corrected.url.text], "Renamed")
        XCTAssertThrowsError(try store.editRecent(corrected.url.text, deployment: second, name: "Duplicate"))
        XCTAssertEqual(store.recents, [third.url.text, corrected.url.text, second.url.text])
        XCTAssertEqual(store.names[corrected.url.text], "Renamed")
        XCTAssertThrowsError(try store.editRecent(corrected.url.text, deployment: Deployment.parse("https://corrected.test/other/"), name: "Other"))
        XCTAssertEqual(store.recents, [third.url.text, corrected.url.text, second.url.text])
        XCTAssertEqual(store.names[corrected.url.text], "Renamed")
        let reloaded = try SelectionStore(file: dir.appendingPathComponent("servers.json"))
        XCTAssertEqual(reloaded.recents, store.recents)
        XCTAssertEqual(reloaded.names, store.names)
        let moved = try Deployment.parse("https://third.test/moved/")
        try store.editRecent(third.url.text, deployment: moved, name: "Third")
        XCTAssertEqual(store.lastURL, moved.url.text)
    }

    @MainActor
    func testSelectExistingServerKeepsSavedName() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        let store = try SelectionStore(file: dir.appendingPathComponent("servers.json"))
        let deployment = try Deployment.parse("https://example.test/")
        try store.select(deployment, name: "Work")
        let savedName = try store.select(deployment)
        XCTAssertEqual(savedName, "Work")
        XCTAssertEqual(store.names[deployment.url.text], "Work")
    }

    @MainActor
    func testFailedEditSaveLeavesMemoryAndFileUnchanged() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        let file = dir.appendingPathComponent("servers.json")
        let store = try SelectionStore(file: file)
        try store.select(Deployment.parse("https://example.test/"), name: "Work")
        let before = try Data(contentsOf: file)
        let recents = store.recents
        let names = store.names
        let lastURL = store.lastURL
        try FileManager.default.createDirectory(at: file.appendingPathExtension("new"), withIntermediateDirectories: false)
        XCTAssertThrowsError(try store.editRecent(recents[0], deployment: Deployment.parse("https://edited.test/"), name: "Edited"))
        XCTAssertEqual(store.recents, recents)
        XCTAssertEqual(store.names, names)
        XCTAssertEqual(store.lastURL, lastURL)
        XCTAssertEqual(try Data(contentsOf: file), before)
    }
}
