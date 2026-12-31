import XCTest
@testable import Garcon

final class KeyboardMonitorTests: XCTestCase {
    @MainActor
    func testDockedIntersection() async {
        let bounds = CGRect(x: 20, y: 0, width: 400, height: 700)
        func height(_ x: CGFloat, _ y: CGFloat, _ width: CGFloat, _ height: CGFloat) -> Int {
            KeyboardMonitor.dockedHeight(CGRect(x: x, y: y, width: width, height: height), in: bounds)
        }
        XCTAssertEqual(height(0, 420, 800, 400), 280)
        XCTAssertEqual(height(20, 620, 340, 80), 80)
        XCTAssertEqual(height(20, 618, 340, 80), 80)
        XCTAssertEqual(height(20, 617, 340, 80), 0)
        XCTAssertEqual(height(20, 621, 400, 79), 0)
        XCTAssertEqual(height(20, 500, 339, 200), 0)
        XCTAssertEqual(height(450, 500, 400, 200), 0)
        XCTAssertEqual(height(20, 700, 400, 200), 0)
    }
}
