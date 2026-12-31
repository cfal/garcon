import XCTest
@testable import Garcon

final class SceneDelegateAliasTests: XCTestCase {
    func testInstalledSessionClassName() {
        XCTAssertEqual(NSStringFromClass(SceneDelegate.self), "TaoSceneDelegate")
    }
}
