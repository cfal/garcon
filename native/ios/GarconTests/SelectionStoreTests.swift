import XCTest
@testable import Garcon

final class SelectionStoreTests: XCTestCase {
    @MainActor
    func testCorruptionCannotBeOverwritten() async throws {
        let file = try temporaryStoreFile()
        for raw in ["{}", "{\"mounts\":{},\"names\":null}", "{\"mounts\":{},\"scenes\":null}"] {
            let data = Data(raw.utf8)
            try data.write(to: file)
            XCTAssertThrowsError(try SelectionStore(file: file))
            XCTAssertEqual(try Data(contentsOf: file), data)
        }
    }

    @MainActor
    func testPersistenceAndFailedRemoval() async throws {
        let file = try temporaryStoreFile()
        let store = try SelectionStore(file: file)
        let deployment = try Deployment.parse("https://example.test/work/")
        try store.select(deployment, name: " Work ")
        try store.removeRecent(deployment.url.text)
        XCTAssertThrowsError(try store.select(Deployment.parse("https://example.test/other/")))
        XCTAssertTrue(store.recents.isEmpty)
        let route = try XCTUnwrap(CanonicalURL.parse(deployment.url.text + "chat#top"))
        try store.saveScene("one", deployment: deployment, url: deployment.url)
        try store.saveScene("one", deployment: deployment, url: route)
        XCTAssertEqual(try SelectionStore(file: file).restoreScene("one")?.url, route)
        let blocker = file.appendingPathExtension("new")
        try FileManager.default.createDirectory(at: blocker, withIntermediateDirectories: false)
        XCTAssertThrowsError(try store.removeScene("one"))
        XCTAssertNil(store.scene("one"))
        XCTAssertNotNil(try SelectionStore(file: file).scene("one"))
        try FileManager.default.removeItem(at: blocker)
        try store.select(deployment)
        let restored = try SelectionStore(file: file)
        XCTAssertNil(restored.scene("one"))
        XCTAssertNil(restored.names[deployment.url.text])
        let json = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: file)) as? [String: Any])
        XCTAssertNil(json["scenes"])
    }

    @MainActor
    func testNewRouteAfterFailedDeletionSurvivesReopening() async throws {
        let file = try temporaryStoreFile()
        let store = try SelectionStore(file: file)
        let deployment = try Deployment.parse("https://example.test/work/")
        try store.select(deployment, name: "Work")
        try store.saveScene("one", deployment: deployment, url: deployment.url)
        let blocker = file.appendingPathExtension("new")
        try FileManager.default.createDirectory(at: blocker, withIntermediateDirectories: false)
        XCTAssertThrowsError(try store.removeScene("one"))
        XCTAssertNil(store.scene("one"))
        try FileManager.default.removeItem(at: blocker)
        let route = try XCTUnwrap(CanonicalURL.parse(deployment.url.text + "chat#after-failure"))
        try store.saveScene("one", deployment: deployment, url: route)
        XCTAssertEqual(try SelectionStore(file: file).restoreScene("one")?.url, route)
    }

    @MainActor
    func testRepeatedSceneRemovalAfterFailurePersistsDeletion() async throws {
        let file = try temporaryStoreFile()
        let store = try SelectionStore(file: file)
        let deployment = try Deployment.parse("https://example.test/work/")
        try store.saveScene("one", deployment: deployment, url: deployment.url)
        let blocker = file.appendingPathExtension("new")
        try FileManager.default.createDirectory(at: blocker, withIntermediateDirectories: false)
        XCTAssertThrowsError(try store.removeScene("one"))
        try FileManager.default.removeItem(at: blocker)
        try store.removeScene("one")
        XCTAssertNil(try SelectionStore(file: file).scene("one"))
    }

    @MainActor
    func testSceneNameFollowsRecentsMembership() async throws {
        let store = try SelectionStore(file: temporaryStoreFile())
        let first = try Deployment.parse("https://first.test/")
        let second = try Deployment.parse("https://second.test/")
        try store.select(first, name: "Work")
        try store.saveScene("one", deployment: first, url: first.url)
        try store.editRecent(first.url.text, deployment: second, name: "Other")
        try store.saveScene("one", deployment: first, url: first.url)
        XCTAssertEqual(store.scene("one")?.name, "Work")
        try store.saveScene("one", deployment: second, url: second.url)
        try store.saveScene("one", deployment: first, url: first.url)
        XCTAssertNil(store.scene("one")?.name)
        try store.select(first, name: "Work")
        try store.saveScene("one", deployment: first, url: first.url)
        XCTAssertEqual(store.scene("one")?.name, "Work")
        try store.editRecent(first.url.text, deployment: first, name: "")
        try store.saveScene("one", deployment: first, url: first.url)
        XCTAssertNil(store.scene("one")?.name)
    }

    @MainActor
    func testOriginLimitRejectsOnlyTheThirtyThirdOrigin() async throws {
        let file = try temporaryStoreFile()
        let store = try SelectionStore(file: file)
        for index in 0..<SelectionStore.originLimit {
            try store.select(Deployment.parse("https://server\(index).test/"))
        }
        let reopened = try SelectionStore(file: file)
        try reopened.select(Deployment.parse("https://server0.test/"))
        let before = try Data(contentsOf: file)
        XCTAssertThrowsError(try reopened.select(Deployment.parse("https://server32.test/")))
        XCTAssertEqual(reopened.recents.count, SelectionStore.originLimit)
        XCTAssertEqual(try Data(contentsOf: file), before)
    }

    @MainActor
    func testEditRecentPreservesOrderAndRejectsDuplicates() async throws {
        let file = try temporaryStoreFile()
        let store = try SelectionStore(file: file)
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
        let reloaded = try SelectionStore(file: file)
        XCTAssertEqual(reloaded.recents, store.recents)
        XCTAssertEqual(reloaded.names, store.names)
        let moved = try Deployment.parse("https://moved.test/")
        try store.editRecent(third.url.text, deployment: moved, name: "Third")
        XCTAssertEqual(store.lastURL, moved.url.text)
    }

    @MainActor
    func testSelectExistingServerKeepsSavedName() async throws {
        let store = try SelectionStore(file: temporaryStoreFile())
        let deployment = try Deployment.parse("https://example.test/")
        try store.select(deployment, name: "Work")
        try store.select(deployment)
        XCTAssertEqual(store.names[deployment.url.text], "Work")
    }

    @MainActor
    func testFailedEditSaveLeavesMemoryAndFileUnchanged() async throws {
        let file = try temporaryStoreFile()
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
